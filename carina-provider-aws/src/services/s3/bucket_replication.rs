use carina_aws_types::sdk::s3::types::{
    DeleteMarkerReplication, DeleteMarkerReplicationStatus, Destination, ReplicationConfiguration,
    ReplicationRule, ReplicationRuleAndOperator, ReplicationRuleFilter, ReplicationRuleStatus,
    StorageClass, Tag,
};
use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, SnapshotState,
    Value, enum_attr_at_schema_path,
};
use carina_core::schema::CompiledResourceSchema;
use carina_plugin_sdk::{DesiredMap, DesiredScalar, DesiredValue, DesiredValueMut, DesiredView};
use indexmap::IndexMap;

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::{RetryPolicy, enum_attr_error, retry_aws_operation};
use crate::provider::TypedCreateCompletion;
use crate::read_model::{AbsentWhen, AwsReadError, IncompleteRead, ReadScope, found_managed_read};
use crate::read_models_generated::S3BucketReplicationConfigurationReadModel;
use crate::send_models_generated::{
    S3BucketReplicationConfigurationCreateInput, S3BucketReplicationConfigurationUpdateInput,
};
use crate::services::s3::bucket::is_s3_not_configured_error;

/// Insert the provider's canonical V2 replication default into authored
/// rules. The authored schema permits omission; normalization and read-back
/// still converge on the same explicit `{ status = Disabled }` shape.
pub(crate) fn normalize_delete_marker_replication(
    input: &mut DesiredView<'_>,
) -> ProviderResult<()> {
    let Some(DesiredValueMut::List(rules)) = input.attribute_mut("rules") else {
        return Ok(());
    };
    for rule in rules.iter_mut() {
        let DesiredValueMut::Map(fields) = rule else {
            continue;
        };
        let mut default = DesiredMap::new();
        let _ = default.insert_absent(
            "status",
            DesiredValue::Known(DesiredScalar::String("Disabled".into())),
        );
        // Occupied means an authored known or deferred value is already set.
        let _ = fields.insert_absent("delete_marker_replication", DesiredValue::Map(default));
    }
    Ok(())
}

impl AwsProvider {
    pub(crate) async fn read_s3_bucket_replication_configuration(
        &self,
        scope: &ReadScope<'_>,
    ) -> Result<ReadOutcome, AwsReadError> {
        let id = scope.id();
        let identifier = scope.identifier();
        let applied_identifier = identifier;

        let result = scope
            .send(
                "Failed to get bucket replication",
                // This read mapped NoSuchBucket to not-found before #738;
                // it was not re-measured on 2026-12-15.
                AbsentWhen::code("NoSuchBucket"),
                |identifier| {
                    self.s3_client
                        .get_bucket_replication()
                        .bucket(identifier.as_str())
                },
            )
            .await;

        match result {
            Ok(output) => {
                let config = output
                    .replication_configuration()
                    .ok_or_else(|| IncompleteRead {
                        id: id.clone(),
                        attribute: "rules",
                    })?;
                let model = S3BucketReplicationConfigurationReadModel {
                    bucket: crate::read_model::applied_identifier_value(identifier),
                    role: Value::Concrete(ConcreteValue::String(config.role().to_string().into())),
                    rules: Value::Concrete(ConcreteValue::List(
                        config.rules().iter().map(rule_to_value).collect(),
                    )),
                };
                found_managed_read(id, applied_identifier, model)
            }
            Err(e) => {
                if is_s3_not_configured_error(
                    e.sdk_error(),
                    "ReplicationConfigurationNotFoundError",
                ) {
                    return Ok(ReadOutcome::not_found(id.clone()));
                }
                Err(e.into())
            }
        }
    }

    pub(crate) async fn create_s3_bucket_replication_configuration(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        schema: &CompiledResourceSchema,
    ) -> ProviderResult<TypedCreateCompletion> {
        let input = S3BucketReplicationConfigurationCreateInput::decode(resource)?;
        let sent = input.sent();
        let crate::send_models_generated::S3BucketReplicationConfigurationCreateParts {
            bucket,
            role,
            rules,
        } = input.into_parts();
        let bucket = bucket.into_inner();
        let role = role.into_inner();
        let rules = rules.into_inner();
        let identifier =
            crate::helpers::applied_identifier(&resource.id, "s3.PutBucketReplication", bucket)?;
        let outcome = self
            .put_s3_bucket_replication(&resource.id, &identifier, role, &rules, schema)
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

    pub(crate) async fn update_s3_bucket_replication_configuration(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        _from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
        schema: &CompiledResourceSchema,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = S3BucketReplicationConfigurationUpdateInput::decode(to)?;
        let crate::send_models_generated::S3BucketReplicationConfigurationUpdateParts {
            role,
            rules,
        } = input.into_parts();
        let role = role.into_inner();
        let rules = rules.into_inner();
        self.put_s3_bucket_replication(&id, identifier, role, &rules, schema)
            .await
    }

    async fn put_s3_bucket_replication(
        &self,
        id: &ResourceId,
        bucket: &AppliedIdentifier,
        role: String,
        rules: &Value,
        schema: &CompiledResourceSchema,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let applied_identifier = bucket;
        let bucket = bucket.as_str();
        let rules = match rules {
            Value::Concrete(ConcreteValue::List(items)) => items,
            _ => {
                return Err(
                    ProviderError::invalid_input("rules is required and must be a list")
                        .for_resource(id.clone()),
                );
            }
        };

        let sdk_rules: Vec<ReplicationRule> = rules
            .iter()
            .map(|v| build_rule(id, schema, v))
            .collect::<ProviderResult<Vec<_>>>()?;

        let config = ReplicationConfiguration::builder()
            .role(role)
            .set_rules(Some(sdk_rules))
            .build()
            .map_err(|e| {
                ProviderError::api_error_caused_by("Failed to build replication configuration", e)
                    .for_resource(id.clone())
            })?;

        self.s3_client
            .put_bucket_replication()
            .bucket(bucket)
            .replication_configuration(config)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to put bucket replication", e).for_resource(id.clone())
            })?;

        Ok(self
            .read_s3_bucket_replication_configuration(&ReadScope::new(id, applied_identifier))
            .await)
    }

    pub(crate) async fn delete_s3_bucket_replication_configuration_idempotent(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        let result = retry_aws_operation(&self.diagnostics, RetryPolicy::default(), || {
            let client = &self.s3_client;
            client.delete_bucket_replication().bucket(identifier)
        })
        .await;

        match result {
            Ok(_) => Ok(()),
            Err(e)
                if is_s3_not_configured_error(&e, "ReplicationConfigurationNotFoundError")
                    || is_s3_not_configured_error(&e, "NoSuchBucket") =>
            {
                Ok(())
            }
            Err(e) => Err(
                api_error_with_meta("Failed to delete bucket replication", e)
                    .for_resource(id.clone()),
            ),
        }
    }
}

fn build_rule(
    id: &ResourceId,
    schema: &CompiledResourceSchema,
    rule_value: &Value,
) -> ProviderResult<ReplicationRule> {
    let Value::Concrete(ConcreteValue::Map(map)) = rule_value else {
        return Err(
            ProviderError::invalid_input("each rule must be a map").for_resource(id.clone())
        );
    };

    let status = enum_attr_at_schema_path(schema, "rules", &["status"], map.get("status"))
        .map_err(|error| enum_attr_error(id, error))?
        .ok_or_else(|| {
            ProviderError::invalid_input("rule.status is required").for_resource(id.clone())
        })?;
    let destination = match map.get("destination") {
        Some(v) => build_destination(id, schema, v)?,
        None => {
            return Err(ProviderError::invalid_input("rule.destination is required")
                .for_resource(id.clone()));
        }
    };

    // S3 requires every V2 replication rule to carry a `Filter`. Build
    // one from the `filter` attribute, or fall back to an empty filter
    // (matches all objects) so the request is not rejected with
    // `MalformedXML`.
    let filter = match map.get("filter") {
        Some(v) => build_filter(id, v)?,
        None => ReplicationRuleFilter::builder().build(),
    };
    // A `Filter`-based rule must also declare `DeleteMarkerReplication`.
    // Default to `Disabled` when the DSL omits it.
    let delete_marker_status = match map.get("delete_marker_replication") {
        Some(Value::Concrete(ConcreteValue::Map(dm))) => enum_attr_at_schema_path(
            schema,
            "rules",
            &["delete_marker_replication", "status"],
            dm.get("status"),
        )
        .map_err(|error| enum_attr_error(id, error))?
        .map(|attr| DeleteMarkerReplicationStatus::from(attr.api_value()))
        .ok_or_else(|| {
            ProviderError::invalid_input("delete_marker_replication.status is required")
                .for_resource(id.clone())
        })?,
        Some(_) => {
            return Err(
                ProviderError::invalid_input("delete_marker_replication must be a map")
                    .for_resource(id.clone()),
            );
        }
        None => DeleteMarkerReplicationStatus::Disabled,
    };

    let mut builder = ReplicationRule::builder()
        .status(ReplicationRuleStatus::from(status.api_value()))
        .filter(filter)
        .delete_marker_replication(
            DeleteMarkerReplication::builder()
                .status(delete_marker_status)
                .build(),
        )
        .destination(destination);

    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("id") {
        builder = builder.id(s.expose_plaintext());
    }
    // A V2 replication rule (one carrying a `Filter`) must declare a
    // `Priority` — S3 uses it to resolve precedence when rules overlap.
    // Default to 0 (lowest precedence) when the DSL omits it.
    let priority = match map.get("priority") {
        Some(Value::Concrete(ConcreteValue::Int(n))) => {
            crate::helpers::sdk_i32(id, "priority", *n)?
        }
        _ => 0,
    };
    builder = builder.priority(priority);

    builder.build().map_err(|e| {
        ProviderError::api_error_caused_by("Failed to build ReplicationRule", e)
            .for_resource(id.clone())
    })
}

/// Build a single S3 object tag from a `{ key, value }` map.
fn build_filter_tag(id: &ResourceId, value: &Value) -> ProviderResult<Tag> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(
            ProviderError::invalid_input("filter tag must be a map").for_resource(id.clone())
        );
    };
    let key = match map.get("key") {
        Some(Value::Concrete(ConcreteValue::String(s))) => s.expose_plaintext(),
        _ => {
            return Err(
                ProviderError::invalid_input("filter tag.key is required").for_resource(id.clone())
            );
        }
    };
    let val = match map.get("value") {
        Some(Value::Concrete(ConcreteValue::String(s))) => s.expose_plaintext(),
        _ => {
            return Err(ProviderError::invalid_input("filter tag.value is required")
                .for_resource(id.clone()));
        }
    };
    Tag::builder().key(key).value(val).build().map_err(|e| {
        ProviderError::api_error_caused_by("Failed to build filter tag", e).for_resource(id.clone())
    })
}

/// Build a `ReplicationRuleAndOperator` (prefix + tags).
fn build_filter_and(id: &ResourceId, value: &Value) -> ProviderResult<ReplicationRuleAndOperator> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(
            ProviderError::invalid_input("filter.and must be a map").for_resource(id.clone())
        );
    };
    let mut builder = ReplicationRuleAndOperator::builder();
    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("prefix") {
        builder = builder.prefix(s.expose_plaintext());
    }
    match map.get("tags") {
        Some(Value::Concrete(ConcreteValue::List(items))) => {
            let tags: Vec<Tag> = items
                .iter()
                .map(|v| build_filter_tag(id, v))
                .collect::<ProviderResult<Vec<_>>>()?;
            builder = builder.set_tags(Some(tags));
        }
        Some(_) => {
            return Err(
                ProviderError::invalid_input("filter.and.tags must be a list")
                    .for_resource(id.clone()),
            );
        }
        None => {}
    }
    Ok(builder.build())
}

/// Build a `ReplicationRuleFilter` from the DSL `filter` map.
fn build_filter(id: &ResourceId, value: &Value) -> ProviderResult<ReplicationRuleFilter> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(ProviderError::invalid_input("filter must be a map").for_resource(id.clone()));
    };
    let mut builder = ReplicationRuleFilter::builder();
    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("prefix") {
        builder = builder.prefix(s.expose_plaintext());
    }
    if let Some(v) = map.get("tag") {
        builder = builder.tag(build_filter_tag(id, v)?);
    }
    if let Some(v) = map.get("and") {
        builder = builder.and(build_filter_and(id, v)?);
    }
    Ok(builder.build())
}

fn build_destination(
    id: &ResourceId,
    schema: &CompiledResourceSchema,
    value: &Value,
) -> ProviderResult<Destination> {
    let Value::Concrete(ConcreteValue::Map(map)) = value else {
        return Err(
            ProviderError::invalid_input("destination must be a map").for_resource(id.clone())
        );
    };
    let bucket = match map.get("bucket") {
        Some(Value::Concrete(ConcreteValue::String(s))) => s.expose_plaintext(),
        _ => {
            return Err(
                ProviderError::invalid_input("destination.bucket is required")
                    .for_resource(id.clone()),
            );
        }
    };
    let mut builder = Destination::builder().bucket(bucket);
    if let Some(Value::Concrete(ConcreteValue::String(s))) = map.get("account") {
        builder = builder.account(s.expose_plaintext());
    }
    if let Some(storage_class) = enum_attr_at_schema_path(
        schema,
        "rules",
        &["destination", "storage_class"],
        map.get("storage_class"),
    )
    .map_err(|error| enum_attr_error(id, error))?
    {
        builder = builder.storage_class(StorageClass::from(storage_class.api_value()));
    }
    builder.build().map_err(|e| {
        ProviderError::api_error_caused_by("Failed to build Destination", e)
            .for_resource(id.clone())
    })
}

fn rule_to_value(rule: &ReplicationRule) -> Value {
    let mut map = IndexMap::new();
    if let Some(s) = rule.id() {
        map.insert(
            "id".to_string(),
            Value::Concrete(ConcreteValue::String(s.to_string().into())),
        );
    }
    if let Some(p) = rule.priority() {
        map.insert(
            "priority".to_string(),
            Value::Concrete(ConcreteValue::Int(p as i64)),
        );
    }
    if let Some(filter) = rule.filter() {
        map.insert("filter".to_string(), filter_to_value(filter));
    }
    map.insert(
        "status".to_string(),
        Value::Concrete(ConcreteValue::String(
            rule.status().as_str().to_string().into(),
        )),
    );
    if let Some(dm) = rule.delete_marker_replication()
        && let Some(status) = dm.status()
    {
        let mut m = IndexMap::new();
        m.insert(
            "status".to_string(),
            Value::Concrete(ConcreteValue::String(status.as_str().to_string().into())),
        );
        map.insert(
            "delete_marker_replication".to_string(),
            Value::Concrete(ConcreteValue::Map(m)),
        );
    }
    if let Some(dest) = rule.destination() {
        let mut d = IndexMap::new();
        d.insert(
            "bucket".to_string(),
            Value::Concrete(ConcreteValue::String(dest.bucket().to_string().into())),
        );
        if let Some(a) = dest.account() {
            d.insert(
                "account".to_string(),
                Value::Concrete(ConcreteValue::String(a.to_string().into())),
            );
        }
        if let Some(sc) = dest.storage_class() {
            d.insert(
                "storage_class".to_string(),
                Value::Concrete(ConcreteValue::String(sc.as_str().to_string().into())),
            );
        }
        map.insert(
            "destination".to_string(),
            Value::Concrete(ConcreteValue::Map(d)),
        );
    }
    Value::Concrete(ConcreteValue::Map(map))
}

/// Convert an S3 `Tag` into a `{ key, value }` map value.
fn tag_to_value(tag: &Tag) -> Value {
    let mut m = IndexMap::new();
    m.insert(
        "key".to_string(),
        Value::Concrete(ConcreteValue::String(tag.key().to_string().into())),
    );
    m.insert(
        "value".to_string(),
        Value::Concrete(ConcreteValue::String(tag.value().to_string().into())),
    );
    Value::Concrete(ConcreteValue::Map(m))
}

/// Convert a `ReplicationRuleAndOperator` without collapsing present empty
/// strings or collections. Desired-driven diffing must distinguish an
/// explicitly authored empty value from a missing read key.
fn filter_and_to_value(and: &ReplicationRuleAndOperator) -> Value {
    let mut m = IndexMap::new();
    if let Some(p) = and.prefix() {
        m.insert(
            "prefix".to_string(),
            Value::Concrete(ConcreteValue::String(p.to_string().into())),
        );
    }
    let tags = and.tags();
    m.insert(
        "tags".to_string(),
        Value::Concrete(ConcreteValue::List(tags.iter().map(tag_to_value).collect())),
    );
    Value::Concrete(ConcreteValue::Map(m))
}

/// Convert a present `ReplicationRuleFilter`, including an empty match-all
/// filter and present empty prefixes.
fn filter_to_value(filter: &ReplicationRuleFilter) -> Value {
    let mut m = IndexMap::new();
    if let Some(p) = filter.prefix() {
        m.insert(
            "prefix".to_string(),
            Value::Concrete(ConcreteValue::String(p.to_string().into())),
        );
    }
    if let Some(tag) = filter.tag() {
        m.insert("tag".to_string(), tag_to_value(tag));
    }
    if let Some(and) = filter.and() {
        m.insert("and".to_string(), filter_and_to_value(and));
    }
    Value::Concrete(ConcreteValue::Map(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rid() -> ResourceId {
        ResourceId::with_identity("s3.bucket_replication_configuration", "test")
    }

    fn schema() -> &'static CompiledResourceSchema {
        crate::test_resource_schema("s3.BucketReplicationConfiguration")
    }

    fn str_val(s: &str) -> Value {
        Value::Concrete(ConcreteValue::String(s.to_string().into()))
    }

    fn map_val(pairs: Vec<(&str, Value)>) -> Value {
        let mut m = IndexMap::new();
        for (k, v) in pairs {
            m.insert(k.to_string(), v);
        }
        Value::Concrete(ConcreteValue::Map(m))
    }

    fn dest() -> Value {
        map_val(vec![("bucket", str_val("arn:aws:s3:::dest-bucket"))])
    }

    #[test]
    fn invalid_rule_status_is_rejected() {
        let rule_value = map_val(vec![
            ("status", str_val("enabled")),
            ("destination", dest()),
        ]);

        build_rule(&rid(), schema(), &rule_value)
            .expect_err("a non-exact closed-enum leaf must be rejected");
    }

    #[test]
    fn invalid_delete_marker_replication_status_is_rejected() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            (
                "delete_marker_replication",
                map_val(vec![("status", str_val("enabled"))]),
            ),
        ]);

        build_rule(&rid(), schema(), &rule_value)
            .expect_err("a non-exact nested closed-enum leaf must be rejected");
    }

    #[test]
    fn non_map_delete_marker_replication_is_rejected() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            (
                "delete_marker_replication",
                Value::Concrete(ConcreteValue::Bool(true)),
            ),
        ]);

        build_rule(&rid(), schema(), &rule_value)
            .expect_err("a present delete_marker_replication must be a map");
    }

    #[test]
    fn rule_without_filter_gets_empty_filter() {
        // Reproduces carina-rs/carina-provider-aws#273: a V2 replication
        // rule with no `filter` must still emit a `Filter` element,
        // otherwise S3 rejects the request with `MalformedXML`.
        let rule_value = map_val(vec![
            ("id", str_val("replicate-all")),
            ("status", str_val("Enabled")),
            ("destination", dest()),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        assert!(
            rule.filter().is_some(),
            "a replication rule must always carry a Filter element"
        );
    }

    #[test]
    fn rule_without_delete_marker_replication_defaults_to_disabled() {
        // A Filter-based replication rule must also declare
        // DeleteMarkerReplication; default it to Disabled.
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        let status = rule
            .delete_marker_replication()
            .and_then(|d| d.status())
            .expect("delete_marker_replication set");
        assert_eq!(*status, DeleteMarkerReplicationStatus::Disabled);
    }

    #[test]
    fn rule_with_explicit_delete_marker_replication() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            (
                "delete_marker_replication",
                map_val(vec![("status", str_val("Enabled"))]),
            ),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        let status = rule
            .delete_marker_replication()
            .and_then(|d| d.status())
            .expect("delete_marker_replication set");
        assert_eq!(*status, DeleteMarkerReplicationStatus::Enabled);
    }

    #[test]
    fn rule_with_prefix_filter() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            ("filter", map_val(vec![("prefix", str_val("docs/"))])),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        assert_eq!(rule.filter().and_then(|f| f.prefix()), Some("docs/"));
    }

    #[test]
    fn rule_with_and_filter() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            (
                "filter",
                map_val(vec![(
                    "and",
                    map_val(vec![
                        ("prefix", str_val("data/")),
                        (
                            "tags",
                            Value::Concrete(ConcreteValue::List(vec![map_val(vec![
                                ("key", str_val("replicate")),
                                ("value", str_val("yes")),
                            ])])),
                        ),
                    ]),
                )]),
            ),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        let and = rule.filter().and_then(|f| f.and()).expect("and set");
        assert_eq!(and.prefix(), Some("data/"));
        assert_eq!(and.tags().len(), 1);
    }

    #[test]
    fn non_list_filter_and_tags_are_rejected() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            (
                "filter",
                map_val(vec![(
                    "and",
                    map_val(vec![("tags", Value::Concrete(ConcreteValue::Bool(true)))]),
                )]),
            ),
        ]);

        let error = build_rule(&rid(), schema(), &rule_value)
            .expect_err("present filter.and.tags must be a list");
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert!(error.to_string().contains("filter.and.tags must be a list"));
    }

    #[test]
    fn empty_filter_is_preserved_on_read() {
        let empty = ReplicationRuleFilter::builder().build();
        carina_core::assert_differ_eq!(
            filter_to_value(&empty),
            Value::Concrete(ConcreteValue::Map(IndexMap::new()))
        );
    }

    #[test]
    fn disabled_delete_marker_is_preserved_on_read() {
        let built = build_rule(
            &rid(),
            schema(),
            &map_val(vec![
                ("status", str_val("Enabled")),
                ("destination", dest()),
            ]),
        )
        .unwrap();
        let value = rule_to_value(&built);
        let Value::Concrete(ConcreteValue::Map(m)) = value else {
            panic!("expected map");
        };
        let Value::Concrete(ConcreteValue::Map(delete_marker)) =
            m.get("delete_marker_replication").expect("present")
        else {
            panic!("expected delete marker map");
        };
        carina_core::assert_differ_eq!(delete_marker.get("status"), Some(&str_val("Disabled")));
    }

    #[test]
    fn rule_without_priority_defaults_to_zero() {
        // Reproduces carina-rs/carina-provider-aws#349: a V2 replication
        // rule (one carrying a Filter) must declare a Priority, or S3
        // rejects the request with `InvalidRequest: Priority must be
        // specified`. build_rule must always set one.
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        assert_eq!(
            rule.priority(),
            Some(0),
            "an omitted priority must default to 0, not stay unset"
        );
    }

    #[test]
    fn explicit_priority_is_kept() {
        let rule_value = map_val(vec![
            ("status", str_val("Enabled")),
            ("destination", dest()),
            ("priority", Value::Concrete(ConcreteValue::Int(5))),
        ]);
        let rule = build_rule(&rid(), schema(), &rule_value).expect("build_rule should succeed");
        assert_eq!(rule.priority(), Some(5));
    }

    #[test]
    fn zero_priority_is_preserved_on_read() {
        let built = build_rule(
            &rid(),
            schema(),
            &map_val(vec![
                ("status", str_val("Enabled")),
                ("destination", dest()),
            ]),
        )
        .unwrap();
        let value = rule_to_value(&built);
        let Value::Concrete(ConcreteValue::Map(m)) = value else {
            panic!("expected map");
        };
        carina_core::assert_differ_eq!(
            m.get("priority"),
            Some(&Value::Concrete(ConcreteValue::Int(0)))
        );
    }

    #[test]
    fn nonzero_priority_round_trips() {
        let built = build_rule(
            &rid(),
            schema(),
            &map_val(vec![
                ("status", str_val("Enabled")),
                ("destination", dest()),
                ("priority", Value::Concrete(ConcreteValue::Int(3))),
            ]),
        )
        .unwrap();
        let value = rule_to_value(&built);
        let Value::Concrete(ConcreteValue::Map(m)) = value else {
            panic!("expected map");
        };
        carina_core::assert_differ_eq!(
            m.get("priority"),
            Some(&Value::Concrete(ConcreteValue::Int(3)))
        );
    }

    #[test]
    fn explicit_empty_and_default_rule_fields_round_trip() {
        let built = build_rule(
            &rid(),
            schema(),
            &map_val(vec![
                ("id", str_val("")),
                ("status", str_val("Enabled")),
                ("filter", map_val(vec![("prefix", str_val(""))])),
                (
                    "delete_marker_replication",
                    map_val(vec![("status", str_val("Disabled"))]),
                ),
                ("priority", Value::Concrete(ConcreteValue::Int(0))),
                ("destination", dest()),
            ]),
        )
        .unwrap();
        let Value::Concrete(ConcreteValue::Map(read)) = rule_to_value(&built) else {
            panic!("expected rule map");
        };
        carina_core::assert_differ_eq!(read.get("id"), Some(&str_val("")));
        carina_core::assert_differ_eq!(
            read.get("priority"),
            Some(&Value::Concrete(ConcreteValue::Int(0)))
        );
        let Some(Value::Concrete(ConcreteValue::Map(filter))) = read.get("filter") else {
            panic!("expected filter map");
        };
        carina_core::assert_differ_eq!(filter.get("prefix"), Some(&str_val("")));
        let Some(Value::Concrete(ConcreteValue::Map(delete_marker))) =
            read.get("delete_marker_replication")
        else {
            panic!("expected delete-marker map");
        };
        carina_core::assert_differ_eq!(delete_marker.get("status"), Some(&str_val("Disabled")));
    }
}
