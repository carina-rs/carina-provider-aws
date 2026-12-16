use crate::helpers::AttributeChange;
use indexmap::IndexMap;
use std::collections::{BTreeMap, HashMap};

use carina_core::provider::{AppliedIdentifier, ProviderResult, ReadOutcome};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, SnapshotState,
    SnapshotValue, Value,
};
use carina_core::schema::CompiledResourceSchema;

#[allow(deprecated)]
use carina_aws_types::sdk::cloudwatchlogs::operation::list_tags_log_group::ListTagsLogGroupError;

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::provider::AwsCreateAttempt;
use crate::read_model::{AbsentWhen, AwsReadError, ReadScope, found_managed_read};
use crate::read_models_generated::LogsLogGroupReadModelSupplement;
use crate::send_models_generated::{LogsLogGroupCreateInput, LogsLogGroupUpdateInput};

impl AwsProvider {
    /// Read a CloudWatch Logs Log Group
    pub(crate) async fn read_logs_log_group(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        let scope = ReadScope::new(id, identifier);
        let applied_identifier = identifier;
        let identifier = identifier.as_str();

        let result = scope
            .send(
                "Failed to describe log groups",
                AbsentWhen::never(),
                |identifier| {
                    self.logs_client
                        .describe_log_groups()
                        .log_group_name_prefix(identifier.as_str())
                },
            )
            .await?;

        // Find exact match (prefix search can return multiple results)
        if let Some(lg) = result
            .log_groups()
            .iter()
            .find(|lg| lg.log_group_name() == Some(identifier))
        {
            let fields = Self::extract_logs_log_group_attributes(lg);

            // Read tags separately. Empty tags are canonical state, and a
            // failed side read must not erase configured tags.
            // ResourceNotFoundException is from the Logs Smithy model.
            // Measured ap-northeast-1, 2026-12-15: ListTagsLogGroup for an
            // unknown log group returns ResourceNotFoundException.
            #[allow(deprecated)]
            let tags_output = scope
                .send(
                    "ListTagsLogGroup failed; ensure logs:ListTagsLogGroup is allowed",
                    AbsentWhen::service(ListTagsLogGroupError::is_resource_not_found_exception),
                    |identifier| {
                        self.logs_client
                            .list_tags_log_group()
                            .log_group_name(identifier.as_str())
                    },
                )
                .await?;
            let mut tag_map = IndexMap::new();
            if let Some(tags) = tags_output.tags() {
                for (key, val) in tags {
                    tag_map.insert(
                        key.to_string(),
                        Value::Concrete(ConcreteValue::String(val.to_string().into())),
                    );
                }
            }

            // Measured with `aws logs describe-log-groups --log-group-name-prefix <name>
            // --region ap-northeast-1` on 2026-10-29: the response omits
            // deletionProtectionEnabled when it is false.
            let fields = fields.map_deletion_protection_enabled(|value| {
                Some(value.unwrap_or_else(|| Value::Concrete(ConcreteValue::Bool(false))))
            });
            let (_, model) = fields.into_model(
                id,
                LogsLogGroupReadModelSupplement {
                    tags: Value::Concrete(ConcreteValue::Map(tag_map)),
                },
            )?;

            found_managed_read(id, applied_identifier, model)
        } else {
            Ok(ReadOutcome::not_found(id.clone()))
        }
    }

    /// Create a CloudWatch Logs Log Group
    pub(crate) async fn create_logs_log_group<A: AwsCreateAttempt>(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        _schema: &CompiledResourceSchema,
        attempt: A,
    ) -> Result<A::Step, A::Verdict> {
        let input = match LogsLogGroupCreateInput::decode(resource, _schema) {
            Ok(input) => input,
            Err(error) => return Err(attempt.not_created(error)),
        };
        let sent = input.sent();
        let crate::send_models_generated::LogsLogGroupCreateParts {
            deletion_protection_enabled,
            kms_key_id,
            log_group_class,
            log_group_name,
            retention_in_days,
            tags,
        } = input.into_parts();
        let deletion_protection_enabled = deletion_protection_enabled.into_inner();
        let kms_key_id = kms_key_id.into_inner();
        let log_group_class = log_group_class.into_inner();
        let log_group_name = log_group_name.into_inner();
        let retention_in_days = retention_in_days.into_inner();
        let tags = tags.into_inner();
        let tags = crate::send_model::optional_tags_value(tags);
        let identifier = match crate::helpers::applied_identifier(
            &resource.id,
            "logs.CreateLogGroup",
            log_group_name.clone(),
        ) {
            Ok(identifier) => identifier,
            Err(error) => return Err(attempt.not_created(error)),
        };

        let mut req = self
            .logs_client
            .create_log_group()
            .log_group_name(&log_group_name);

        if let Some(enabled) = deletion_protection_enabled {
            req = req.deletion_protection_enabled(enabled);
        }

        if let Some(kms_key_id) = kms_key_id {
            req = req.kms_key_id(kms_key_id);
        }

        if let Some(class) = log_group_class {
            use carina_aws_types::sdk::cloudwatchlogs::types::LogGroupClass;
            req = req.log_group_class(LogGroupClass::from(class.as_str()));
        }

        if let Some(Value::Concrete(ConcreteValue::Map(tag_map))) = tags.as_ref() {
            let mut tags = HashMap::new();
            for (key, value) in tag_map {
                if let Value::Concrete(ConcreteValue::String(val)) = value {
                    tags.insert(key.clone(), val.expose_plaintext().to_string());
                }
            }
            req = req.set_tags(Some(tags));
        }

        if let Err(error) = req.send().await {
            return Err(attempt.not_created(
                api_error_with_meta("Failed to create log group", error)
                    .for_resource(resource.id.clone()),
            ));
        }
        let issued = attempt.issued(identifier.clone(), sent);

        // Set retention if specified
        if let Some(days) = retention_in_days {
            let result = self
                .logs_client
                .put_retention_policy()
                .log_group_name(&log_group_name)
                .retention_in_days(days)
                .send()
                .await;
            if let Err(error) = result {
                let error = api_error_with_meta("Failed to set retention policy", error)
                    .for_resource(resource.id.clone());
                return Err(self.failed_issued(&resource.id, issued, error).await);
            }
        }

        let outcome = self.read_logs_log_group(&resource.id, &identifier).await;
        let completion = self.create_outcome_from_read(
            &resource.id,
            identifier,
            resource.resolved_attributes(),
            outcome,
        );
        self.finish_issued(
            issued,
            completion,
            carina_provider_protocol::PollRequest {
                finality: carina_provider_protocol::PollFinality::Continue,
            },
        )
    }

    /// Update a CloudWatch Logs Log Group
    pub(crate) async fn update_logs_log_group(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
        _schema: &CompiledResourceSchema,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = LogsLogGroupUpdateInput::decode(to)?;
        let crate::send_models_generated::LogsLogGroupUpdateParts {
            deletion_protection_enabled,
            retention_in_days,
            tags,
        } = input.into_parts();
        let deletion_protection_enabled = deletion_protection_enabled.into_inner();
        let retention_in_days = retention_in_days.into_inner();
        let tags = tags.into_inner();
        let deletion_protection_enabled =
            deletion_protection_enabled.resolve(|| Ok(Some(false)))?;
        // Update retention
        match retention_in_days {
            AttributeChange::Set(Some(days)) | AttributeChange::Unchanged(Some(days)) => {
                self.logs_client
                    .put_retention_policy()
                    .log_group_name(identifier.as_str())
                    .retention_in_days(days)
                    .send()
                    .await
                    .map_err(|e| {
                        api_error_with_meta("Failed to set retention policy", e)
                            .for_resource(id.clone())
                    })?;
            }
            AttributeChange::Removed => {
                // If retention was previously set but now removed, delete the policy
                self.logs_client
                    .delete_retention_policy()
                    .log_group_name(identifier.as_str())
                    .send()
                    .await
                    .map_err(|e| {
                        api_error_with_meta("Failed to delete retention policy", e)
                            .for_resource(id.clone())
                    })?;
            }
            AttributeChange::Set(None) | AttributeChange::Unchanged(None) => {}
        }

        let current_deletion_protection = match from.attributes.get("deletion_protection_enabled") {
            Some(Value::Concrete(ConcreteValue::Bool(enabled))) => Some(*enabled),
            _ => None,
        };
        let desired_deletion_protection = deletion_protection_enabled;
        if let Some(enabled) = desired_deletion_protection
            && desired_deletion_protection != current_deletion_protection
        {
            self.logs_client
                .put_log_group_deletion_protection()
                .log_group_identifier(identifier.as_str())
                .deletion_protection_enabled(enabled)
                .send()
                .await
                .map_err(|error| {
                    api_error_with_meta("Failed to update log group deletion protection", error)
                        .for_resource(id.clone())
                })?;
        }

        // Update tags
        self.apply_logs_tags(&id, identifier.as_str(), tags, Some(&from.attributes))
            .await?;

        Ok(self.read_logs_log_group(&id, identifier).await)
    }

    /// Delete a CloudWatch Logs Log Group
    pub(crate) async fn delete_logs_log_group(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        self.logs_client
            .delete_log_group()
            .log_group_name(identifier)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to delete log group", e).for_resource(id.clone())
            })?;
        Ok(())
    }

    /// Apply CloudWatch Logs tags
    async fn apply_logs_tags(
        &self,
        id: &ResourceId,
        log_group_name: &str,
        desired: AttributeChange<Option<crate::send_model::Tags>>,
        current: Option<&BTreeMap<String, SnapshotValue>>,
    ) -> ProviderResult<()> {
        let current_tags = match current.and_then(|c| c.get("tags")) {
            Some(Value::Concrete(ConcreteValue::Map(m))) => m.clone(),
            _ => IndexMap::new(),
        };

        // Tags to remove
        let (desired_tags, keys_to_remove): (_, Vec<String>) = match desired {
            AttributeChange::Set(tags) | AttributeChange::Unchanged(tags) => {
                let tags = tags.unwrap_or_default();
                let removed = current_tags
                    .keys()
                    .filter(|key| !tags.contains_key(*key))
                    .cloned()
                    .collect();
                (tags, removed)
            }
            AttributeChange::Removed => (
                crate::send_model::Tags::new(),
                current_tags.keys().cloned().collect(),
            ),
        };

        if !keys_to_remove.is_empty() {
            #[allow(deprecated)]
            let mut req = self
                .logs_client
                .untag_log_group()
                .log_group_name(log_group_name);
            for key in &keys_to_remove {
                req = req.tags(key);
            }
            req.send().await.map_err(|e| {
                api_error_with_meta("Failed to untag log group", e).for_resource(id.clone())
            })?;
        }

        // Tags to add/update
        let mut tags_to_add = HashMap::new();
        for (key, val) in &desired_tags {
            let should_add = match current_tags.get(key) {
                Some(Value::Concrete(ConcreteValue::String(current_val))) => {
                    current_val.expose_plaintext() != val.as_str()
                }
                _ => true,
            };
            if should_add {
                tags_to_add.insert(key.clone(), val.clone());
            }
        }

        if !tags_to_add.is_empty() {
            #[allow(deprecated)]
            self.logs_client
                .tag_log_group()
                .log_group_name(log_group_name)
                .set_tags(Some(tags_to_add))
                .send()
                .await
                .map_err(|e| {
                    api_error_with_meta("Failed to tag log group", e).for_resource(id.clone())
                })?;
        }

        Ok(())
    }
}
