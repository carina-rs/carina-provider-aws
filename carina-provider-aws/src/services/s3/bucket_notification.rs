use carina_aws_types::sdk::s3::types::{
    Event, EventBridgeConfiguration, FilterRule, FilterRuleName, LambdaFunctionConfiguration,
    NotificationConfiguration, NotificationConfigurationFilter, QueueConfiguration, S3KeyFilter,
    TopicConfiguration,
};
use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, SnapshotState,
    Value,
};
use indexmap::IndexMap;

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::{RetryPolicy, retry_aws_operation};
use crate::provider::TypedCreateCompletion;
use crate::read_model::{AbsentWhen, AwsReadError, ReadScope, found_managed_read};
use crate::read_models_generated::S3BucketNotificationConfigurationReadModel;
use crate::send_models_generated::{
    S3BucketNotificationConfigurationCreateInput, S3BucketNotificationConfigurationUpdateInput,
};
use crate::services::s3::bucket::is_s3_not_configured_error;

impl AwsProvider {
    pub(crate) async fn read_s3_bucket_notification_configuration(
        &self,
        scope: &ReadScope<'_>,
    ) -> Result<ReadOutcome, AwsReadError> {
        let id = scope.id();
        let identifier = scope.identifier();

        let result = scope
            .send(
                "Failed to get bucket notification configuration",
                // This read mapped NoSuchBucket to not-found before #738;
                // it was not re-measured on 2026-12-15.
                AbsentWhen::code("NoSuchBucket"),
                |identifier| {
                    self.s3_client
                        .get_bucket_notification_configuration()
                        .bucket(identifier.as_str())
                },
            )
            .await;

        match result {
            Ok(output) => {
                let topics: Vec<Value> = output
                    .topic_configurations()
                    .iter()
                    .map(topic_to_value)
                    .collect();
                let queues: Vec<Value> = output
                    .queue_configurations()
                    .iter()
                    .map(queue_to_value)
                    .collect();
                let lambdas: Vec<Value> = output
                    .lambda_function_configurations()
                    .iter()
                    .map(lambda_to_value)
                    .collect();
                let event_bridge_configuration = output
                    .event_bridge_configuration()
                    .map(|_| Value::Concrete(ConcreteValue::Map(IndexMap::new())));

                found_managed_read(
                    id,
                    identifier,
                    S3BucketNotificationConfigurationReadModel {
                        bucket: crate::read_model::applied_identifier_value(identifier),
                        topic_configurations: Value::Concrete(ConcreteValue::List(topics)),
                        queue_configurations: Value::Concrete(ConcreteValue::List(queues)),
                        lambda_function_configurations: Value::Concrete(ConcreteValue::List(
                            lambdas,
                        )),
                        event_bridge_configuration,
                    },
                )
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn create_s3_bucket_notification_configuration(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    ) -> ProviderResult<TypedCreateCompletion> {
        let input = S3BucketNotificationConfigurationCreateInput::decode(resource)?;
        let sent = input.sent();
        let crate::send_models_generated::S3BucketNotificationConfigurationCreateParts {
            bucket,
            event_bridge_configuration,
            lambda_function_configurations,
            queue_configurations,
            topic_configurations,
        } = input.into_parts();
        let bucket = bucket.into_inner();
        let event_bridge_configuration = event_bridge_configuration.into_inner();
        let lambda_function_configurations = lambda_function_configurations.into_inner();
        let queue_configurations = queue_configurations.into_inner();
        let topic_configurations = topic_configurations.into_inner();
        let identifier = crate::helpers::applied_identifier(
            &resource.id,
            "s3.PutBucketNotificationConfiguration",
            bucket,
        )?;
        let outcome = self
            .put_s3_bucket_notification(
                &resource.id,
                &identifier,
                event_bridge_configuration.as_ref(),
                lambda_function_configurations.as_ref(),
                queue_configurations.as_ref(),
                topic_configurations.as_ref(),
            )
            .await?;
        Ok((
            sent,
            self.create_outcome_from_read(
                &resource.id,
                identifier,
                resource.resolved_attributes(),
                outcome,
            ),
        ))
    }

    pub(crate) async fn update_s3_bucket_notification_configuration(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        _from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = S3BucketNotificationConfigurationUpdateInput::decode(to)?;
        let crate::send_models_generated::S3BucketNotificationConfigurationUpdateParts {
            event_bridge_configuration,
            lambda_function_configurations,
            queue_configurations,
            topic_configurations,
        } = input.into_parts();
        let event_bridge_configuration = event_bridge_configuration.into_inner();
        let lambda_function_configurations = lambda_function_configurations.into_inner();
        let queue_configurations = queue_configurations.into_inner();
        let topic_configurations = topic_configurations.into_inner();
        let event_bridge_configuration = event_bridge_configuration.resolve(|| Ok(None))?;
        let lambda_function_configurations = lambda_function_configurations.resolve(|| Ok(None))?;
        let queue_configurations = queue_configurations.resolve(|| Ok(None))?;
        let topic_configurations = topic_configurations.resolve(|| Ok(None))?;
        self.put_s3_bucket_notification(
            &id,
            identifier,
            event_bridge_configuration.as_ref(),
            lambda_function_configurations.as_ref(),
            queue_configurations.as_ref(),
            topic_configurations.as_ref(),
        )
        .await
    }

    async fn put_s3_bucket_notification(
        &self,
        id: &ResourceId,
        bucket: &AppliedIdentifier,
        event_bridge_configuration: Option<&Value>,
        lambda_function_configurations: Option<&Value>,
        queue_configurations: Option<&Value>,
        topic_configurations: Option<&Value>,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let applied_identifier = bucket;
        let bucket = bucket.as_str();
        let topics = match topic_configurations {
            Some(Value::Concrete(ConcreteValue::List(items))) => items
                .iter()
                .map(|v| build_topic(id, v))
                .collect::<ProviderResult<Vec<_>>>()?,
            _ => Vec::new(),
        };
        let queues = match queue_configurations {
            Some(Value::Concrete(ConcreteValue::List(items))) => items
                .iter()
                .map(|v| build_queue(id, v))
                .collect::<ProviderResult<Vec<_>>>()?,
            _ => Vec::new(),
        };
        let lambdas = match lambda_function_configurations {
            Some(Value::Concrete(ConcreteValue::List(items))) => items
                .iter()
                .map(|v| build_lambda(id, v))
                .collect::<ProviderResult<Vec<_>>>()?,
            _ => Vec::new(),
        };
        let event_bridge =
            event_bridge_configuration.map(|_| EventBridgeConfiguration::builder().build());

        let mut config = NotificationConfiguration::builder()
            .set_topic_configurations(if topics.is_empty() {
                None
            } else {
                Some(topics)
            })
            .set_queue_configurations(if queues.is_empty() {
                None
            } else {
                Some(queues)
            })
            .set_lambda_function_configurations(if lambdas.is_empty() {
                None
            } else {
                Some(lambdas)
            });
        if let Some(eb) = event_bridge {
            config = config.event_bridge_configuration(eb);
        }
        let config = config.build();

        self.s3_client
            .put_bucket_notification_configuration()
            .bucket(bucket)
            .notification_configuration(config)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to put bucket notification configuration", e)
                    .for_resource(id.clone())
            })?;

        Ok(self
            .read_s3_bucket_notification_configuration(&ReadScope::new(id, applied_identifier))
            .await)
    }

    pub(crate) async fn delete_s3_bucket_notification_configuration_idempotent(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        let result = retry_aws_operation(&self.diagnostics, RetryPolicy::default(), || {
            let client = &self.s3_client;
            client
                .put_bucket_notification_configuration()
                .bucket(identifier)
                .notification_configuration(NotificationConfiguration::builder().build())
        })
        .await;

        match result {
            Ok(_) => Ok(()),
            Err(e) if is_s3_not_configured_error(&e, "NoSuchBucket") => Ok(()),
            Err(e) => Err(api_error_with_meta(
                "Failed to clear bucket notification configuration",
                e,
            )
            .for_resource(id.clone())),
        }
    }
}

fn build_topic(id: &ResourceId, value: &Value) -> ProviderResult<TopicConfiguration> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(
            ProviderError::invalid_input("topic_configurations entry must be a map")
                .for_resource(id.clone()),
        );
    };
    let topic_arn = require_string_field(id, map, "topic_arn", "topic_configurations")?;
    let events = build_events(id, map, "topic_configurations")?;

    let mut builder = TopicConfiguration::builder()
        .topic_arn(topic_arn)
        .set_events(Some(events));
    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("id") {
        builder = builder.id(s.expose_plaintext());
    }
    if let Some(filter) = build_filter(id, map, "topic_configurations")? {
        builder = builder.filter(filter);
    }
    builder.build().map_err(|e| {
        ProviderError::api_error_caused_by("Failed to build TopicConfiguration", e)
            .for_resource(id.clone())
    })
}

fn build_queue(id: &ResourceId, value: &Value) -> ProviderResult<QueueConfiguration> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(
            ProviderError::invalid_input("queue_configurations entry must be a map")
                .for_resource(id.clone()),
        );
    };
    let queue_arn = require_string_field(id, map, "queue_arn", "queue_configurations")?;
    let events = build_events(id, map, "queue_configurations")?;

    let mut builder = QueueConfiguration::builder()
        .queue_arn(queue_arn)
        .set_events(Some(events));
    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("id") {
        builder = builder.id(s.expose_plaintext());
    }
    if let Some(filter) = build_filter(id, map, "queue_configurations")? {
        builder = builder.filter(filter);
    }
    builder.build().map_err(|e| {
        ProviderError::api_error_caused_by("Failed to build QueueConfiguration", e)
            .for_resource(id.clone())
    })
}

fn build_lambda(id: &ResourceId, value: &Value) -> ProviderResult<LambdaFunctionConfiguration> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(ProviderError::invalid_input(
            "lambda_function_configurations entry must be a map",
        )
        .for_resource(id.clone()));
    };
    let lambda_arn = require_string_field(
        id,
        map,
        "lambda_function_arn",
        "lambda_function_configurations",
    )?;
    let events = build_events(id, map, "lambda_function_configurations")?;

    let mut builder = LambdaFunctionConfiguration::builder()
        .lambda_function_arn(lambda_arn)
        .set_events(Some(events));
    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("id") {
        builder = builder.id(s.expose_plaintext());
    }
    if let Some(filter) = build_filter(id, map, "lambda_function_configurations")? {
        builder = builder.filter(filter);
    }
    builder.build().map_err(|e| {
        ProviderError::api_error_caused_by("Failed to build LambdaFunctionConfiguration", e)
            .for_resource(id.clone())
    })
}

fn require_string_field(
    id: &ResourceId,
    map: &IndexMap<String, Value>,
    field: &str,
    parent: &str,
) -> ProviderResult<String> {
    match map.get(field) {
        Some(Value::Concrete(ConcreteValue::String(s))) => Ok(s.expose_plaintext().to_string()),
        _ => Err(
            ProviderError::invalid_input(format!("{parent}.{field} is required"))
                .for_resource(id.clone()),
        ),
    }
}

fn build_events(
    id: &ResourceId,
    map: &IndexMap<String, Value>,
    parent: &str,
) -> ProviderResult<Vec<Event>> {
    match map.get("events") {
        Some(Value::Concrete(ConcreteValue::List(items))) => items
            .iter()
            .map(|v| match v {
                Value::Concrete(ConcreteValue::String(s)) => Ok(Event::from(s.expose_plaintext())),
                Value::Concrete(ConcreteValue::CanonicalEnum(event)) => {
                    Ok(Event::from(event.api_value()))
                }
                _ => Err(ProviderError::invalid_input(format!(
                    "{parent}.events must be a list of strings"
                ))
                .for_resource(id.clone())),
            })
            .collect(),
        _ => Err(
            ProviderError::invalid_input(format!("{parent}.events is required"))
                .for_resource(id.clone()),
        ),
    }
}

fn build_filter(
    id: &ResourceId,
    map: &IndexMap<String, Value>,
    parent: &str,
) -> ProviderResult<Option<NotificationConfigurationFilter>> {
    let Some(Value::Concrete(ConcreteValue::Map(filter_map))) = map.get("filter") else {
        return Ok(None);
    };
    let Some(Value::Concrete(ConcreteValue::List(rules))) = filter_map.get("filter_rules") else {
        return Ok(Some(NotificationConfigurationFilter::builder().build()));
    };

    let sdk_rules: Vec<FilterRule> = rules
        .iter()
        .map(|v| {
            let Value::Concrete(ConcreteValue::Map(rule_map)) = v else {
                return Err(ProviderError::invalid_input(format!(
                    "{parent}.filter.filter_rules entry must be a map"
                ))
                .for_resource(id.clone()));
            };
            let name = match rule_map.get("name") {
                Some(Value::Concrete(ConcreteValue::String(name))) => name.expose_plaintext(),
                Some(Value::Concrete(ConcreteValue::CanonicalEnum(name))) => name.api_value(),
                _ => {
                    return Err(ProviderError::invalid_input(format!(
                        "{parent}.filter.filter_rules.name is required"
                    ))
                    .for_resource(id.clone()));
                }
            };
            let name = if name.eq_ignore_ascii_case("prefix") {
                FilterRuleName::Prefix
            } else if name.eq_ignore_ascii_case("suffix") {
                FilterRuleName::Suffix
            } else {
                return Err(ProviderError::invalid_input(format!(
                    "{parent}.filter.filter_rules.name must be prefix or suffix"
                ))
                .for_resource(id.clone()));
            };
            let value = require_string_field(id, rule_map, "value", "filter.filter_rules")?;
            Ok(FilterRule::builder().name(name).value(value).build())
        })
        .collect::<ProviderResult<Vec<_>>>()?;

    let key = S3KeyFilter::builder()
        .set_filter_rules(Some(sdk_rules))
        .build();
    Ok(Some(
        NotificationConfigurationFilter::builder().key(key).build(),
    ))
}

fn topic_to_value(t: &TopicConfiguration) -> Value {
    let mut m = IndexMap::new();
    if let Some(s) = t.id() {
        m.insert(
            "id".to_string(),
            Value::Concrete(ConcreteValue::String(s.to_string().into())),
        );
    }
    m.insert(
        "topic_arn".to_string(),
        Value::Concrete(ConcreteValue::String(t.topic_arn().to_string().into())),
    );
    m.insert("events".to_string(), events_to_value(t.events()));
    if let Some(f) = t.filter() {
        m.insert("filter".to_string(), filter_to_value(f));
    }
    Value::Concrete(ConcreteValue::Map(m))
}

fn queue_to_value(q: &QueueConfiguration) -> Value {
    let mut m = IndexMap::new();
    if let Some(s) = q.id() {
        m.insert(
            "id".to_string(),
            Value::Concrete(ConcreteValue::String(s.to_string().into())),
        );
    }
    m.insert(
        "queue_arn".to_string(),
        Value::Concrete(ConcreteValue::String(q.queue_arn().to_string().into())),
    );
    m.insert("events".to_string(), events_to_value(q.events()));
    if let Some(f) = q.filter() {
        m.insert("filter".to_string(), filter_to_value(f));
    }
    Value::Concrete(ConcreteValue::Map(m))
}

fn lambda_to_value(l: &LambdaFunctionConfiguration) -> Value {
    let mut m = IndexMap::new();
    if let Some(s) = l.id() {
        m.insert(
            "id".to_string(),
            Value::Concrete(ConcreteValue::String(s.to_string().into())),
        );
    }
    m.insert(
        "lambda_function_arn".to_string(),
        Value::Concrete(ConcreteValue::String(
            l.lambda_function_arn().to_string().into(),
        )),
    );
    m.insert("events".to_string(), events_to_value(l.events()));
    if let Some(f) = l.filter() {
        m.insert("filter".to_string(), filter_to_value(f));
    }
    Value::Concrete(ConcreteValue::Map(m))
}

fn events_to_value(events: &[Event]) -> Value {
    Value::Concrete(ConcreteValue::List(
        events
            .iter()
            .map(|e| Value::Concrete(ConcreteValue::String(e.as_str().to_string().into())))
            .collect(),
    ))
}

fn filter_to_value(f: &NotificationConfigurationFilter) -> Value {
    let mut outer = IndexMap::new();
    if let Some(key) = f.key() {
        let rules: Vec<Value> = key
            .filter_rules()
            .iter()
            .map(|r| {
                let mut m = IndexMap::new();
                if let Some(n) = r.name() {
                    m.insert(
                        "name".to_string(),
                        Value::Concrete(ConcreteValue::String(n.as_str().to_string().into())),
                    );
                }
                if let Some(v) = r.value() {
                    m.insert(
                        "value".to_string(),
                        Value::Concrete(ConcreteValue::String(v.to_string().into())),
                    );
                }
                Value::Concrete(ConcreteValue::Map(m))
            })
            .collect();
        outer.insert(
            "filter_rules".to_string(),
            Value::Concrete(ConcreteValue::List(rules)),
        );
    }
    Value::Concrete(ConcreteValue::Map(outer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_events_keep_wire_punctuation_for_every_destination() {
        let schema = crate::schemas::generated::s3::bucket_notification_configuration::s3_bucket_notification_configuration_config().schema.validate().unwrap();
        let events = [
            "s3:ObjectCreated:*",
            "s3:ObjectCreated:Put",
            "s3:ObjectAnnotation:Delete",
            "s3:ObjectRetention:Put",
        ];
        let id =
            ResourceId::with_identity("s3.BucketNotificationConfiguration", "canonical-events");
        for parent in [
            "topic_configurations",
            "queue_configurations",
            "lambda_function_configurations",
        ] {
            let configurations = Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(IndexMap::from([(
                    "events".to_string(),
                    Value::Concrete(ConcreteValue::List(
                        events
                            .iter()
                            .map(|event| Value::Concrete(ConcreteValue::String((*event).into())))
                            .collect(),
                    )),
                )])),
            )]));
            let canonical = schema
                .effective_attribute(parent)
                .unwrap()
                .canonicalize_state(configurations)
                .into_present()
                .unwrap();
            let Value::Concrete(ConcreteValue::List(configurations)) = canonical else {
                panic!("notification list")
            };
            let Value::Concrete(ConcreteValue::Map(configuration)) = &configurations[0] else {
                panic!("notification map")
            };
            let sdk_events = build_events(&id, configuration, parent).unwrap();
            assert_eq!(
                sdk_events.iter().map(Event::as_str).collect::<Vec<_>>(),
                events
            );
        }
    }

    #[test]
    fn legacy_filter_rule_case_is_normalized() {
        let id = ResourceId::with_identity("s3.bucket_notification_configuration", "test");
        let rule = Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                "name".to_string(),
                Value::Concrete(ConcreteValue::String("Prefix".into())),
            ),
            (
                "value".to_string(),
                Value::Concrete(ConcreteValue::String("images/".into())),
            ),
        ])));
        let fields = IndexMap::from([(
            "filter".to_string(),
            Value::Concrete(ConcreteValue::Map(IndexMap::from([(
                "filter_rules".to_string(),
                Value::Concrete(ConcreteValue::List(vec![rule])),
            )]))),
        )]);

        let filter = build_filter(&id, &fields, "topic_configurations")
            .unwrap()
            .unwrap();
        assert_eq!(
            filter.key().unwrap().filter_rules()[0].name(),
            Some(&FilterRuleName::Prefix)
        );
    }
}
