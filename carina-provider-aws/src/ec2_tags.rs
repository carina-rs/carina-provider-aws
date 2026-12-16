//! EC2 tag helper functions

use indexmap::IndexMap;
use std::collections::{BTreeMap, HashMap};

use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{ConcreteValue, ResourceId, SnapshotValue, Value};

use crate::AwsProvider;
use crate::aws_operation::EC2_CREATE_TOKEN_TAG;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::AttributeChange;
use crate::send_model::Tags;

/// Convert user-authored tag values to SDK tags.
///
/// Provider entry points reject the provider-owned discovery key. This final
/// filter prevents an internal caller from ever overwriting it even after a
/// validation bug; callers that need a `TagSpecification` build from here.
pub(crate) fn value_to_ec2_tags(value: &Value) -> Vec<carina_aws_types::sdk::ec2::types::Tag> {
    let mut tags = Vec::new();
    if let Value::Concrete(ConcreteValue::Map(map)) = value {
        for (key, val) in map {
            if key != EC2_CREATE_TOKEN_TAG
                && let Value::Concrete(ConcreteValue::String(v)) = val
            {
                tags.push(
                    carina_aws_types::sdk::ec2::types::Tag::builder()
                        .key(key)
                        .value(v.expose_plaintext())
                        .build(),
                );
            }
        }
    }
    tags
}

/// Reject a user-authored provider discovery tag at the common EC2 boundary.
pub(crate) fn validate_ec2_user_tags(
    resource_id: &ResourceId,
    attributes: &HashMap<String, Value>,
) -> ProviderResult<()> {
    if !resource_id.resource_type.as_str().starts_with("ec2.") {
        return Ok(());
    }
    let has_reserved_key = matches!(
        attributes.get("tags"),
        Some(Value::Concrete(ConcreteValue::Map(tags)))
            if tags.contains_key(EC2_CREATE_TOKEN_TAG)
    );
    if has_reserved_key {
        return Err(ProviderError::invalid_input(format!(
            "tag key `{EC2_CREATE_TOKEN_TAG}` is reserved for provider-managed create discovery"
        ))
        .for_resource(resource_id.clone()));
    }
    Ok(())
}

impl AwsProvider {
    /// Extract tags from EC2 tag list into a Value::Map.
    ///
    /// `carina:create-token` is provider-owned discovery metadata. It is
    /// intentionally absent from state, so it cannot create drift.
    pub(crate) fn ec2_tags_to_value(
        tags: &[carina_aws_types::sdk::ec2::types::Tag],
    ) -> Option<Value> {
        let mut tag_map: IndexMap<String, Value> = IndexMap::new();
        for tag in tags {
            if let (Some(key), Some(value)) = (tag.key(), tag.value()) {
                if key == EC2_CREATE_TOKEN_TAG {
                    continue;
                }
                tag_map.insert(
                    key.to_string(),
                    Value::Concrete(ConcreteValue::String(value.to_string().into())),
                );
            }
        }
        if tag_map.is_empty() {
            None
        } else {
            Some(Value::Concrete(ConcreteValue::Map(tag_map)))
        }
    }

    /// Apply a tag change, deleting all old user keys on explicit removal.
    pub(crate) async fn apply_ec2_tags(
        &self,
        resource_id: &ResourceId,
        ec2_resource_id: &str,
        change: AttributeChange<Option<Tags>>,
        from_attributes: Option<&BTreeMap<String, SnapshotValue>>,
    ) -> ProviderResult<()> {
        let old_keys: std::collections::HashSet<&String> =
            if let Some(Value::Concrete(ConcreteValue::Map(tags))) =
                from_attributes.and_then(|attrs| attrs.get("tags"))
            {
                tags.keys()
                    .filter(|key| key.as_str() != EC2_CREATE_TOKEN_TAG)
                    .collect()
            } else {
                std::collections::HashSet::new()
            };
        let (tags, removed_keys): (_, Vec<&String>) = match change {
            AttributeChange::Set(tags) | AttributeChange::Unchanged(tags) => {
                if tags
                    .as_ref()
                    .is_some_and(|tags| tags.contains_key(EC2_CREATE_TOKEN_TAG))
                {
                    return Err(ProviderError::invalid_input(format!(
                        "tag key `{EC2_CREATE_TOKEN_TAG}` is reserved for provider-managed create discovery"
                    )).for_resource(resource_id.clone()));
                }
                let removed = old_keys
                    .into_iter()
                    .filter(|key| !tags.as_ref().is_some_and(|tags| tags.contains_key(*key)))
                    .collect();
                (tags, removed)
            }
            AttributeChange::Removed => (None, old_keys.into_iter().collect()),
        };
        if !removed_keys.is_empty() {
            let mut req = self.ec2_client.delete_tags().resources(ec2_resource_id);
            for key in removed_keys {
                req = req.tags(
                    carina_aws_types::sdk::ec2::types::Tag::builder()
                        .key(key.as_str())
                        .build(),
                );
            }
            req.send().await.map_err(|error| {
                api_error_with_meta("Failed to delete tags", error)
                    .for_resource(resource_id.clone())
            })?;
        }
        // EC2 upserts every desired tag, including unchanged values.
        if let Some(tags) = tags
            && !tags.is_empty()
        {
            let mut req = self.ec2_client.create_tags().resources(ec2_resource_id);
            for (key, value) in tags {
                req = req.tags(
                    carina_aws_types::sdk::ec2::types::Tag::builder()
                        .key(key)
                        .value(value)
                        .build(),
                );
            }
            req.send().await.map_err(|error| {
                api_error_with_meta("Failed to tag resource", error)
                    .for_resource(resource_id.clone())
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    use carina_core::differ::Diff;
    use carina_core::provider::RawSavedAttrs;
    use carina_core::resource::{ResolvedResource, Resource};
    use winterbaume_core::{MockAws, MockRequest, MockResponse, MockService};

    #[derive(Default)]
    struct TagRecordingEc2Service {
        request_bodies: Mutex<Vec<String>>,
    }

    impl MockService for TagRecordingEc2Service {
        fn service_name(&self) -> &str {
            "ec2"
        }

        fn url_patterns(&self) -> Vec<&str> {
            vec![r"^https://ec2\.[^/]+\.amazonaws\.com"]
        }

        fn handle(
            &self,
            request: MockRequest,
        ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
            let body =
                String::from_utf8(request.body.to_vec()).expect("EC2 Query body must be UTF-8");
            self.request_bodies
                .lock()
                .expect("request-body lock")
                .push(body.clone());
            let action = body
                .split('&')
                .find_map(|pair| pair.strip_prefix("Action="))
                .expect("EC2 Query action");
            let response = match action {
                "DeleteTags" => MockResponse::xml(
                    200,
                    r#"<DeleteTagsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"/>"#,
                ),
                "CreateTags" => MockResponse::xml(
                    200,
                    r#"<CreateTagsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"/>"#,
                ),
                other => panic!("unexpected EC2 action {other}: {body}"),
            };
            Box::pin(async move { response })
        }
    }

    // --- ec2_tags_to_value tests ---

    #[test]
    fn test_ec2_tags_to_value_empty() {
        let tags: Vec<carina_aws_types::sdk::ec2::types::Tag> = vec![];
        carina_core::assert_differ_eq!(AwsProvider::ec2_tags_to_value(&tags), None);
    }

    #[test]
    fn test_ec2_tags_to_value_single_tag() {
        let tags = vec![
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key("Name")
                .value("my-resource")
                .build(),
        ];
        let result = AwsProvider::ec2_tags_to_value(&tags);
        assert!(result.is_some());
        if let Some(Value::Concrete(ConcreteValue::Map(map))) = result {
            carina_core::assert_differ_eq!(
                map.get("Name"),
                Some(&Value::Concrete(ConcreteValue::String(
                    "my-resource".to_string().into()
                )))
            );
        } else {
            panic!("Expected Value::Map");
        }
    }

    #[test]
    fn test_ec2_tags_to_value_multiple_tags() {
        let tags = vec![
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key("Name")
                .value("test")
                .build(),
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key("Environment")
                .value("production")
                .build(),
        ];
        let result = AwsProvider::ec2_tags_to_value(&tags);
        if let Some(Value::Concrete(ConcreteValue::Map(map))) = result {
            assert_eq!(map.len(), 2);
            carina_core::assert_differ_eq!(
                map.get("Name"),
                Some(&Value::Concrete(ConcreteValue::String(
                    "test".to_string().into()
                )))
            );
            carina_core::assert_differ_eq!(
                map.get("Environment"),
                Some(&Value::Concrete(ConcreteValue::String(
                    "production".to_string().into()
                )))
            );
        } else {
            panic!("Expected Value::Map with 2 entries");
        }
    }

    #[test]
    fn create_token_tag_is_hidden_from_read_state() {
        let tags = vec![
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key("carina:create-token")
                .value("discovery-token")
                .build(),
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key("Name")
                .value("visible")
                .build(),
        ];

        let Some(Value::Concrete(ConcreteValue::Map(map))) = AwsProvider::ec2_tags_to_value(&tags)
        else {
            panic!("expected visible tags");
        };
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("Name"));
        assert!(!map.contains_key("carina:create-token"));
    }

    #[test]
    fn test_ec2_tags_to_value_missing_key_or_value() {
        // Tag with no key set
        let tags = vec![carina_aws_types::sdk::ec2::types::Tag::builder().build()];
        carina_core::assert_differ_eq!(AwsProvider::ec2_tags_to_value(&tags), None);
    }

    // --- value_to_ec2_tags tests ---

    #[test]
    fn test_value_to_ec2_tags_from_map() {
        let value = Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                "Name".to_string(),
                Value::Concrete(ConcreteValue::String("test".to_string().into())),
            ),
            (
                "Env".to_string(),
                Value::Concrete(ConcreteValue::String("prod".to_string().into())),
            ),
        ])));
        let tags = value_to_ec2_tags(&value);
        assert_eq!(tags.len(), 2);
        // Check both tags exist (order not guaranteed from HashMap)
        let tag_map: HashMap<String, String> = tags
            .iter()
            .map(|t| {
                (
                    t.key().unwrap_or("").to_string(),
                    t.value().unwrap_or("").to_string(),
                )
            })
            .collect();
        assert_eq!(tag_map.get("Name"), Some(&"test".to_string()));
        assert_eq!(tag_map.get("Env"), Some(&"prod".to_string()));
    }

    #[test]
    fn test_value_to_ec2_tags_non_map_value() {
        let value = Value::Concrete(ConcreteValue::String("not a map".to_string().into()));
        let tags = value_to_ec2_tags(&value);
        assert!(tags.is_empty());
    }

    #[test]
    fn test_value_to_ec2_tags_non_string_values_skipped() {
        let value = Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                "Name".to_string(),
                Value::Concrete(ConcreteValue::String("test".to_string().into())),
            ),
            ("Count".to_string(), Value::Concrete(ConcreteValue::Int(42))),
        ])));
        let tags = value_to_ec2_tags(&value);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].key(), Some("Name"));
        assert_eq!(tags[0].value(), Some("test"));
    }

    #[test]
    fn test_value_to_ec2_tags_empty_map() {
        let value = Value::Concrete(ConcreteValue::Map(IndexMap::new()));
        let tags = value_to_ec2_tags(&value);
        assert!(tags.is_empty());
    }

    #[test]
    fn create_token_tag_is_rejected_as_reserved_input() {
        let value = Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                "carina:create-token".to_string(),
                Value::Concrete(ConcreteValue::String("replacement".to_string().into())),
            ),
            (
                "Name".to_string(),
                Value::Concrete(ConcreteValue::String("visible".to_string().into())),
            ),
        ])));

        let id = ResourceId::with_provider_identity("aws", "ec2.Vpc", "example", None);
        let error = validate_ec2_user_tags(&id, &HashMap::from([("tags".to_string(), value)]))
            .expect_err("provider-owned create-token tags must be rejected");

        assert_eq!(error.variant_name(), "invalid_input");
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert!(error.to_string().contains(EC2_CREATE_TOKEN_TAG));
    }

    #[tokio::test]
    async fn updating_user_tags_rejects_reserved_create_token_before_aws_calls() {
        let service = Arc::new(TagRecordingEc2Service::default());
        let mock = MockAws::builder()
            .with_service(Arc::clone(&service))
            .build();
        let config = crate::BoundedSdkConfig::for_test(mock.sdk_config("us-east-1").await);
        let provider =
            AwsProvider::from_sdk_config("us-east-1".to_string(), Vec::new(), Vec::new(), &config);
        let id = ResourceId::with_provider_identity(
            "aws",
            "ec2.Vpc",
            "example",
            Some("example".to_string()),
        );
        let old_tags = Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                EC2_CREATE_TOKEN_TAG.to_string(),
                Value::Concrete(ConcreteValue::String("original-token".into())),
            ),
            (
                "Old".to_string(),
                Value::Concrete(ConcreteValue::String("remove-me".into())),
            ),
        ])));
        let new_tags = Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                EC2_CREATE_TOKEN_TAG.to_string(),
                Value::Concrete(ConcreteValue::String("replacement-token".into())),
            ),
            (
                "Name".to_string(),
                Value::Concrete(ConcreteValue::String("updated".into())),
            ),
        ])));

        let error = provider
            .apply_ec2_tags(
                &id,
                "vpc-12345678",
                AttributeChange::Set(
                    crate::send_model::optional_tags(
                        &{
                            let mut resource = Resource::from_id(id.clone());
                            resource.attributes.insert("tags".into(), new_tags);
                            resource
                        },
                        "tags",
                    )
                    .unwrap(),
                ),
                Some(&std::collections::BTreeMap::from([(
                    "tags".to_string(),
                    old_tags,
                )])),
            )
            .await
            .expect_err("reserved tag update must fail");

        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert!(error.to_string().contains(EC2_CREATE_TOKEN_TAG));
        let bodies = service.request_bodies.lock().expect("request-body lock");
        assert!(
            bodies.is_empty(),
            "validation must precede AWS calls: {bodies:?}"
        );
    }

    #[test]
    fn read_state_without_create_token_has_no_plan_diff() {
        let desired_tags = Value::Concrete(ConcreteValue::Map(IndexMap::from([(
            "Name".to_string(),
            Value::Concrete(ConcreteValue::String("visible".into())),
        )])));
        let desired = Resource::with_provider("aws", "ec2.Vpc", "example", None)
            .with_attribute("tags", desired_tags);
        let aws_tags = vec![
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key(EC2_CREATE_TOKEN_TAG)
                .value("discovery-token")
                .build(),
            carina_aws_types::sdk::ec2::types::Tag::builder()
                .key("Name")
                .value("visible")
                .build(),
        ];
        let read_tags = AwsProvider::ec2_tags_to_value(&aws_tags).expect("visible user tag");
        let current = crate::read_model::test_existing_state(
            desired.id.clone(),
            HashMap::from([("tags".to_string(), read_tags)]),
        )
        .with_identifier("vpc-12345678");
        let registry = crate::schemas::schema_registry();
        let saved = RawSavedAttrs::default().lift(&registry);
        let router = crate::test_comparison_router();
        let comparison = router
            .comparison_for(&registry, &desired.id)
            .expect("VPC comparison context");

        let desired = ResolvedResource::new(desired.into_resolved_dependency_phase_for_test());
        let result = crate::test_diff(&desired, &current, &saved, None, comparison);

        assert!(matches!(result, Diff::NoChange(_)), "{result:?}");
    }
}
