//! Provider declarations and identifier-only post-mutation read continuations.

use std::collections::HashMap;
use std::sync::OnceLock;

pub use carina_aws_types::ReadBackPredicate;
use carina_aws_types::Transience;
use carina_core::provider::{
    AppliedIdentifier, AppliedState, Observation, ProviderError, ProviderResult, ReadOutcome,
};
use carina_core::resource::{AbsoluteBindingAddress, NoPlaceholder, Resource, ResourceId, Value};
use carina_core::schema::CompiledResourceSchema;
use serde::{Deserialize, Serialize};

use crate::AwsProvider;
use crate::provider::CreateCompletion;
use crate::read_model::{AwsReadError, AwsReadErrorKind};

/// One schema-checked declaration; applicability belongs to its predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadBackRequirement {
    attribute: String,
    predicate: ReadBackPredicate,
}

impl ReadBackRequirement {
    pub fn new(attribute: impl Into<String>, predicate: ReadBackPredicate) -> Self {
        Self {
            attribute: attribute.into(),
            predicate,
        }
    }

    pub fn attribute(&self) -> &str {
        &self.attribute
    }

    fn applies(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        schema: &CompiledResourceSchema,
    ) -> ProviderResult<bool> {
        match self.predicate {
            ReadBackPredicate::AcmDnsDvo => resource
                .get_enum_attr(schema, self.predicate.input_attribute())
                .map(|value| {
                    value.is_some_and(|value| {
                        carina_aws_types::sdk::acm::types::ValidationMethod::from(value.api_value())
                            == carina_aws_types::sdk::acm::types::ValidationMethod::Dns
                    })
                })
                .map_err(|error| crate::helpers::enum_attr_error(&resource.id, error)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadBackRequirements(Vec<ReadBackRequirement>);

/// Validated DSL attribute roots. A pending read always explains what is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub struct NonEmptyAttributeNames(Vec<String>);

impl TryFrom<Vec<String>> for NonEmptyAttributeNames {
    type Error = String;
    fn try_from(mut names: Vec<String>) -> Result<Self, Self::Error> {
        if names.is_empty()
            || names.iter().any(|name| {
                name.is_empty()
                    || !name
                        .bytes()
                        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'_')
                    || name.as_bytes()[0].is_ascii_digit()
            })
        {
            return Err(
                "read-back missing attributes must be non-empty DSL attribute roots".into(),
            );
        }
        names.sort();
        names.dedup();
        Ok(Self(names))
    }
}
impl From<NonEmptyAttributeNames> for Vec<String> {
    fn from(names: NonEmptyAttributeNames) -> Self {
        names.0
    }
}

impl From<NonEmptyAttributeNames> for carina_core::provider::NonEmptyMissingAttributes {
    fn from(names: NonEmptyAttributeNames) -> Self {
        names.0.try_into().expect("attribute names are non-empty")
    }
}

/// No request values, observed snapshots, retry counters, or clocks are persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadBackContinuation {
    identifier: AppliedIdentifier,
    resource_type: String,
}

impl ReadBackContinuation {
    pub fn identifier(&self) -> &AppliedIdentifier {
        &self.identifier
    }

    pub(crate) fn validate(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        if id.provider != "aws"
            || self.resource_type != id.resource_type.as_str()
            || &self.identifier != identifier
        {
            return Err(ProviderError::internal(
                "read-back continuation does not match its resource or identifier",
            )
            .for_resource(id.clone()));
        }
        Ok(())
    }
}

fn declarations(resource_type: &str) -> &'static [ReadBackRequirement] {
    static DECLARATIONS: OnceLock<HashMap<&'static str, Vec<ReadBackRequirement>>> =
        OnceLock::new();
    DECLARATIONS
        .get_or_init(|| {
            crate::schemas::generated::configs()
                .into_iter()
                .filter(|config| config.schema.kind() == carina_core::schema::SchemaKind::Resource)
                .map(|config| (config.resource_type_name, config.await_on_read_back))
                .collect()
        })
        .get(resource_type)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Terminal-only output: a final host poll cannot construct another pending step.
#[derive(Debug)]
pub(crate) enum ReadBackCompletion {
    Success(AppliedState),
    Partial {
        identifier: AppliedIdentifier,
        attributes: HashMap<String, Value>,
        reason: ProviderError,
        missing_attributes: NonEmptyAttributeNames,
    },
    Failed {
        observation: Observation,
        error: ProviderError,
    },
}

pub(crate) fn finish_final_read_back(completion: CreateCompletion) -> ReadBackCompletion {
    match completion {
        CreateCompletion::Success(state) => ReadBackCompletion::Success(state),
        CreateCompletion::Partial {
            identifier,
            attributes,
            reason,
            missing_attributes,
        } => ReadBackCompletion::Partial {
            identifier,
            attributes,
            reason,
            missing_attributes,
        },
        CreateCompletion::ReadBackPending {
            continuation,
            attributes,
            reason,
            missing_attributes,
        } => ReadBackCompletion::Partial {
            identifier: continuation.identifier,
            attributes,
            reason,
            missing_attributes,
        },
        CreateCompletion::Failed {
            identifier: _,
            observation,
            error,
        } => ReadBackCompletion::Failed { observation, error },
    }
}

/// The mutation kind controls create-only failure classification, never token state.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ReadBackKind {
    Create,
    Update,
}

pub(crate) fn invalid_read_back(
    id: &ResourceId,
    identifier: AppliedIdentifier,
    error: ProviderError,
) -> CreateCompletion {
    let error = error.for_resource(id.clone());
    CreateCompletion::Failed {
        identifier,
        observation: Observation::ReadFailed(error.clone()),
        error,
    }
}

impl AwsProvider {
    pub(crate) fn update_read_back_requirements(
        &self,
        resource: &crate::helpers::UpdateResource,
    ) -> ProviderResult<ReadBackRequirements> {
        for requirement in declarations(resource.id.resource_type.as_str()) {
            // A removed input does not activate a read-back requirement.
            resource.attribute_change(requirement.predicate.input_attribute())?;
        }
        self.declared_read_back_requirements(&resource.id, &resource.materialized_attributes())
    }

    pub(crate) fn declared_read_back_requirements(
        &self,
        id: &ResourceId,
        attributes: &HashMap<String, Value>,
    ) -> ProviderResult<ReadBackRequirements> {
        let requirements = declarations(id.resource_type.as_str());
        if requirements.is_empty() {
            return Ok(ReadBackRequirements::default());
        }
        let schema = self
            .resource_schema(id.resource_type.as_str())
            .ok_or_else(|| {
                ProviderError::internal("read-back resource schema is absent")
                    .for_resource(id.clone())
            })?;
        let mut resource: Resource = Resource::from_id(id.clone());
        resource.attributes = attributes.clone().into_iter().collect();
        requirements
            .iter()
            .filter_map(|requirement| match requirement.applies(&resource, schema) {
                Ok(true) => Some(Ok(requirement.clone())),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            })
            .collect::<ProviderResult<Vec<_>>>()
            .map(ReadBackRequirements)
    }

    pub(crate) fn classify_read_back(
        &self,
        id: &ResourceId,
        identifier: AppliedIdentifier,
        fallback: HashMap<String, Value>,
        outcome: Result<ReadOutcome, AwsReadError>,
        requirements: ReadBackRequirements,
    ) -> CreateCompletion {
        let permanent_error = match &outcome {
            Err(error) => match error.kind() {
                AwsReadErrorKind::Provider(error) => {
                    !matches!(error, ProviderError::NotFound(_))
                        && Transience::of_provider_error(error) == Transience::Permanent
                }
                AwsReadErrorKind::Absent | AwsReadErrorKind::Incomplete => false,
            },
            Ok(_) => false,
        };
        let (attributes, missing, reason) = match outcome {
            Ok(ReadOutcome::Found { state }) => {
                let missing = requirements
                    .0
                    .iter()
                    .filter(|requirement| !state.attributes().contains_key(requirement.attribute()))
                    .map(|requirement| requirement.attribute.clone())
                    .collect::<Vec<_>>();
                if missing.is_empty() {
                    return CreateCompletion::Success(state);
                }
                let reason = ProviderError::api_error(format!(
                    "post-apply read-back is incomplete: {}",
                    missing.join(", ")
                ));
                let attributes =
                    match crate::read_model::live_attributes(state.id(), state.attributes()) {
                        Ok(attributes) => attributes,
                        Err(error) => return invalid_read_back(id, identifier, error),
                    };
                (attributes, missing, reason)
            }
            other => {
                let reason = match other {
                    Ok(ReadOutcome::NotFound { .. }) => {
                        ProviderError::api_error("post-apply read-back did not find the resource")
                    }
                    Err(error) => {
                        let context = match error.kind() {
                            AwsReadErrorKind::Absent => {
                                "post-apply read-back did not find the resource"
                            }
                            AwsReadErrorKind::Incomplete | AwsReadErrorKind::Provider(_) => {
                                "post-apply read-back failed"
                            }
                        };
                        ProviderError::api_error_caused_by(context, error.into_provider_error())
                    }
                    Ok(ReadOutcome::Found { .. }) => unreachable!(),
                };
                let Some(schema) = self.resource_schema(id.resource_type.as_str()) else {
                    return invalid_read_back(
                        id,
                        identifier,
                        ProviderError::internal("read-back resource schema is absent"),
                    );
                };
                let missing = schema.attributes().keys().cloned().collect();
                (fallback, missing, reason)
            }
        };
        let missing_attributes = match NonEmptyAttributeNames::try_from(missing) {
            Ok(names) => names,
            Err(error) => return invalid_read_back(id, identifier, ProviderError::internal(error)),
        };
        if permanent_error {
            return CreateCompletion::Partial {
                identifier,
                attributes,
                reason,
                missing_attributes,
            };
        }
        CreateCompletion::ReadBackPending {
            continuation: ReadBackContinuation {
                identifier,
                resource_type: id.resource_type.to_string(),
            },
            attributes,
            reason,
            missing_attributes,
        }
    }

    pub(crate) async fn read_back_by_identifier(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        continuation: &ReadBackContinuation,
        kind: ReadBackKind,
    ) -> CreateCompletion {
        let fallback = resource.resolved_attributes();
        let requirements = match self.declared_read_back_requirements(&resource.id, &fallback) {
            Ok(requirements) => requirements,
            Err(error) => {
                return invalid_read_back(&resource.id, continuation.identifier.clone(), error);
            }
        };
        self.observe_read_back(
            &resource.id,
            continuation.identifier.clone(),
            fallback,
            requirements,
            kind,
        )
        .await
    }

    pub(crate) async fn observe_read_back(
        &self,
        id: &ResourceId,
        identifier: AppliedIdentifier,
        fallback: HashMap<String, Value>,
        requirements: ReadBackRequirements,
        kind: ReadBackKind,
    ) -> CreateCompletion {
        if let Some(requirement) = requirements
            .0
            .iter()
            .find(|requirement| requirement.predicate == ReadBackPredicate::AcmDnsDvo)
        {
            return self
                .read_acm_certificate_back(
                    id,
                    identifier,
                    fallback,
                    requirements.clone(),
                    requirement.attribute(),
                    kind,
                )
                .await;
        }
        let outcome = self.read_managed(id, &identifier).await;
        self.classify_read_back(id, identifier, fallback, outcome, requirements)
    }
}

#[cfg(test)]
mod tests {
    use crate::AwsCreateToken;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn absent_read_back_stays_pending_with_the_not_found_reason() {
        use crate::provider::CreateCompletion;
        use crate::read_model::AwsReadError;
        use carina_core::provider::{AppliedIdentifier, ProviderError};
        use carina_core::resource::ResourceId;

        let (provider, connector) = crate::test_http::provider([]);
        let id = ResourceId::with_provider_identity("aws", "s3.Bucket", "test", None);
        let completion = provider.classify_read_back(
            &id,
            AppliedIdentifier::new("missing-bucket").unwrap(),
            Default::default(),
            Err(AwsReadError::absent_for_test(
                id.clone(),
                ProviderError::not_found("missing-bucket").for_resource(id.clone()),
            )),
            Default::default(),
        );
        let CreateCompletion::ReadBackPending { reason, .. } = completion else {
            panic!("absent reads must remain pending: {completion:?}");
        };
        assert!(reason.detail().cause().is_some());
        let reason =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(reason);
        assert_eq!(
            reason.to_wire().message,
            "post-apply read-back did not find the resource"
        );
        connector.assert_finished();
    }

    #[test]
    fn non_empty_attribute_names_reject_empty_or_invalid_roots() {
        for names in [
            vec![],
            vec![""],
            vec!["DomainValidationOptions"],
            vec!["domain_validation_options[0]"],
            vec!["1attribute"],
        ] {
            assert!(
                super::NonEmptyAttributeNames::try_from(
                    names.into_iter().map(str::to_string).collect::<Vec<_>>()
                )
                .is_err()
            );
        }
        let names = super::NonEmptyAttributeNames::try_from(vec![
            "domain_name".into(),
            "certificate_arn".into(),
            "domain_name".into(),
        ])
        .unwrap();
        assert_eq!(
            Vec::<String>::from(names),
            ["certificate_arn", "domain_name"]
        );
    }

    #[test]
    fn read_back_tokens_require_identifier_and_only_continuation_metadata() {
        let token = serde_json::json!({"phase":"read_back", "identifier":"certificate-arn", "resource_type":"acm.Certificate"});
        let decoded: AwsCreateToken = serde_json::from_value(token.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), token);
        for field in ["identifier", "resource_type"] {
            let mut bad = token.clone();
            bad.as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<AwsCreateToken>(bad).is_err(),
                "missing {field}"
            );
        }
        for value in [serde_json::json!(""), serde_json::Value::Null] {
            let mut bad = token.clone();
            bad["identifier"] = value;
            assert!(serde_json::from_value::<AwsCreateToken>(bad).is_err());
        }
        for field in ["request_values", "requirements", "missing"] {
            let mut bad = token.clone();
            bad[field] = serde_json::json!([]);
            assert!(
                serde_json::from_value::<AwsCreateToken>(bad).is_err(),
                "unknown {field}"
            );
        }
    }

    #[test]
    fn saved_token_needs_only_identifier_and_resource_type() {
        let token = serde_json::json!({"phase":"read_back", "identifier":"certificate-arn", "resource_type":"acm.Certificate"});
        let decoded: AwsCreateToken = serde_json::from_value(token.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), token);
    }

    #[test]
    fn acm_dns_predicate_attribute_exists_in_schema() {
        let schema = crate::schemas::generated::acm::certificate::acm_certificate_config().schema;
        assert!(
            schema
                .attributes()
                .contains_key(super::ReadBackPredicate::AcmDnsDvo.input_attribute())
        );
    }

    async fn provider() -> crate::AwsProvider {
        let mock = winterbaume_core::MockAws::builder().build();
        let config = crate::BoundedSdkConfig::for_test(mock.sdk_config("us-east-1").await);
        crate::AwsProvider::from_sdk_config("us-east-1".into(), vec![], vec![], &config)
    }

    #[tokio::test]
    async fn incomplete_read_back_stays_pending_but_internal_provider_errors_finish_partial() {
        use carina_core::provider::AppliedIdentifier;
        use carina_core::resource::Resource;

        use crate::provider::CreateCompletion;
        use crate::read_model::{IncompleteRead, LocalReadError};

        let provider = provider().await;
        let resource: Resource = Resource::with_provider("aws", "ec2.Subnet", "test", None);
        let identifier = AppliedIdentifier::new("subnet-123").unwrap();
        let pending = provider.classify_read_back(
            &resource.id,
            identifier.clone(),
            Default::default(),
            Err(IncompleteRead {
                id: resource.id.clone(),
                attribute: "vpc_id",
            }
            .into()),
            Default::default(),
        );
        assert!(
            matches!(&pending, CreateCompletion::ReadBackPending { .. }),
            "incomplete reads must stay pending: {pending:?}"
        );
        let super::ReadBackCompletion::Partial { reason, .. } =
            super::finish_final_read_back(pending)
        else {
            panic!("the final incomplete read-back must finish partial")
        };
        let reason =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(reason)
                .to_string();
        assert!(reason.contains("post-apply read-back failed"), "{reason}");
        assert!(
            reason.contains("AWS read omitted required canonical attribute vpc_id"),
            "{reason}"
        );

        let completion = provider.classify_read_back(
            &resource.id,
            identifier,
            Default::default(),
            Err(LocalReadError::internal("read failed").into()),
            Default::default(),
        );
        assert!(
            matches!(completion, CreateCompletion::Partial { .. }),
            "internal provider errors must finish partial immediately: {completion:?}"
        );
    }

    #[tokio::test]
    async fn generated_subnet_incomplete_read_stays_pending_and_plan_time_read_is_internal() {
        use carina_core::provider::{AppliedIdentifier, ProviderError, ReadRequest};
        use carina_core::resource::Resource;
        use winterbaume_core::{MockAws, MockRequest, MockResponse, MockService};

        use crate::provider::CreateCompletion;

        struct PartialSubnet;
        impl MockService for PartialSubnet {
            fn service_name(&self) -> &str {
                "partial-ec2-subnet"
            }

            fn url_patterns(&self) -> Vec<&str> {
                vec![r"^https://ec2\."]
            }

            fn handle(
                &self,
                request: MockRequest,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MockResponse> + Send + '_>>
            {
                assert!(
                    std::str::from_utf8(&request.body)
                        .unwrap()
                        .contains("Action=DescribeSubnets")
                );
                Box::pin(async {
                    MockResponse::xml(
                        200,
                        r#"<DescribeSubnetsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
                            <requestId>test</requestId>
                            <subnetSet><item><subnetId>subnet-123</subnetId></item></subnetSet>
                        </DescribeSubnetsResponse>"#,
                    )
                })
            }
        }

        let mock = MockAws::builder().with_service(PartialSubnet).build();
        let config = crate::BoundedSdkConfig::for_test(mock.sdk_config("us-east-1").await);
        let provider =
            crate::AwsProvider::from_sdk_config("us-east-1".into(), vec![], vec![], &config);
        let resource: Resource = Resource::with_provider("aws", "ec2.Subnet", "test", None);
        let identifier = AppliedIdentifier::new("subnet-123").unwrap();

        for kind in [super::ReadBackKind::Create, super::ReadBackKind::Update] {
            let completion = provider
                .observe_read_back(
                    &resource.id,
                    identifier.clone(),
                    Default::default(),
                    Default::default(),
                    kind,
                )
                .await;
            let CreateCompletion::ReadBackPending { reason, .. } = completion else {
                panic!("incomplete generated reads must stay pending: {completion:?}")
            };
            let reason =
                carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(
                    reason,
                )
                .to_string();
            assert!(
                reason.contains("AWS read omitted required canonical attribute vpc_id"),
                "{reason}"
            );
        }

        let outcome = carina_core::provider::Provider::read(
            &provider,
            &resource.id,
            &identifier,
            ReadRequest,
        )
        .await;
        let Err(error @ ProviderError::Internal(_)) = outcome else {
            panic!("incomplete plan-time reads must return an internal error: {outcome:?}")
        };
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
                .to_string();
        assert!(
            error.contains("AWS read omitted required canonical attribute vpc_id"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn sqs_missing_queue_arn_stays_pending_and_plan_time_read_is_internal() {
        use winterbaume_core::{MockAws, MockRequest, MockResponse, MockService};

        struct PartialQueue;
        impl MockService for PartialQueue {
            fn service_name(&self) -> &str {
                "partial-sqs-queue"
            }

            fn url_patterns(&self) -> Vec<&str> {
                vec![r"^https://sqs\."]
            }

            fn handle(
                &self,
                request: MockRequest,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MockResponse> + Send + '_>>
            {
                let response = match request
                    .headers
                    .get("x-amz-target")
                    .unwrap()
                    .to_str()
                    .unwrap()
                {
                    "AmazonSQS.GetQueueAttributes" => MockResponse::json(
                        200,
                        r#"{"Attributes":{"VisibilityTimeout":"30","MessageRetentionPeriod":"345600","DelaySeconds":"0","MaximumMessageSize":"1048576","ReceiveMessageWaitTimeSeconds":"0","CreatedTimestamp":"1","LastModifiedTimestamp":"1"}}"#,
                    ),
                    "AmazonSQS.ListQueueTags" => MockResponse::json(200, r#"{"Tags":{}}"#),
                    target => panic!("unexpected SQS operation: {target}"),
                };
                Box::pin(async move { response })
            }
        }

        let mock = MockAws::builder().with_service(PartialQueue).build();
        let config = crate::BoundedSdkConfig::for_test(mock.sdk_config("us-east-1").await);
        let provider =
            crate::AwsProvider::from_sdk_config("us-east-1".into(), vec![], vec![], &config);
        assert_incomplete_managed_read(
            &provider,
            "sqs.Queue",
            "https://sqs.us-east-1.amazonaws.com/123456789012/test",
            "queue_arn",
        )
        .await;
    }

    #[tokio::test]
    async fn s3_missing_ownership_rule_stays_pending_and_plan_time_read_is_internal() {
        use winterbaume_core::{MockAws, MockRequest, MockResponse, MockService};

        struct PartialOwnershipControls;
        impl MockService for PartialOwnershipControls {
            fn service_name(&self) -> &str {
                "partial-s3-ownership-controls"
            }

            fn url_patterns(&self) -> Vec<&str> {
                vec![r"^https://[^/]*s3[.-]"]
            }

            fn handle(
                &self,
                request: MockRequest,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MockResponse> + Send + '_>>
            {
                assert_eq!(request.method, "GET");
                assert!(request.uri.contains("ownershipControls"), "{}", request.uri);
                Box::pin(async {
                    MockResponse::xml(
                        200,
                        r#"<OwnershipControls xmlns="http://s3.amazonaws.com/doc/2006-03-01/"/>"#,
                    )
                })
            }
        }

        let mock = MockAws::builder()
            .with_service(PartialOwnershipControls)
            .build();
        let config = crate::BoundedSdkConfig::for_test(mock.sdk_config("us-east-1").await);
        let provider =
            crate::AwsProvider::from_sdk_config("us-east-1".into(), vec![], vec![], &config);
        assert_incomplete_managed_read(
            &provider,
            "s3.BucketOwnershipControls",
            "test-bucket",
            "object_ownership",
        )
        .await;
    }

    async fn assert_incomplete_managed_read(
        provider: &crate::AwsProvider,
        resource_type: &str,
        identifier: &str,
        attribute: &str,
    ) {
        use carina_core::provider::{AppliedIdentifier, ProviderError, ReadRequest};
        use carina_core::resource::Resource;

        use crate::provider::CreateCompletion;

        let resource: Resource = Resource::with_provider("aws", resource_type, "test", None);
        let identifier = AppliedIdentifier::new(identifier).unwrap();
        let expected = format!("AWS read omitted required canonical attribute {attribute}");

        for kind in [super::ReadBackKind::Create, super::ReadBackKind::Update] {
            let completion = provider
                .observe_read_back(
                    &resource.id,
                    identifier.clone(),
                    Default::default(),
                    Default::default(),
                    kind,
                )
                .await;
            let CreateCompletion::ReadBackPending { reason, .. } = completion else {
                panic!("incomplete {resource_type} reads must stay pending: {completion:?}")
            };
            let reason =
                carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(
                    reason,
                )
                .to_string();
            assert!(reason.contains(&expected), "{reason}");
        }

        let outcome =
            carina_core::provider::Provider::read(provider, &resource.id, &identifier, ReadRequest)
                .await;
        let Err(error @ ProviderError::Internal(_)) = outcome else {
            panic!("incomplete plan-time reads must return an internal error: {outcome:?}")
        };
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
                .to_string();
        assert!(error.contains(&expected), "{error}");
    }

    #[tokio::test]
    async fn read_back_invalid_schema_returns_typed_failure() {
        use super::ReadBackRequirements;
        use carina_core::provider::{AppliedIdentifier, ReadOutcome};
        use carina_core::resource::Resource;
        let mut provider = provider().await;
        for resource_type in ["test.Unknown", "test.Empty"] {
            if resource_type == "test.Empty" {
                provider.schema_registry.insert(
                    "aws",
                    carina_core::schema::ResourceSchema::new(resource_type)
                        .validate()
                        .unwrap(),
                );
            }
            let resource: Resource = Resource::with_provider("aws", resource_type, "test", None);
            let id = resource.id;
            let completion = provider.classify_read_back(
                &id,
                AppliedIdentifier::new("issued").unwrap(),
                Default::default(),
                Ok(ReadOutcome::not_found(id.clone())),
                ReadBackRequirements::default(),
            );
            assert!(
                matches!(completion, crate::provider::CreateCompletion::Failed { .. }),
                "invalid schema must fail without panicking: {completion:?}"
            );
        }
    }

    #[tokio::test]
    async fn transient_read_back_error_retains_source() {
        use carina_core::provider::{AppliedIdentifier, ProviderError};
        use carina_core::resource::Resource;
        let provider = provider().await;
        let resource: Resource = Resource::with_provider("aws", "s3.Bucket", "test", None);
        let error = ProviderError::api_error_caused_by(
            "GetBucket failed",
            std::io::Error::other("transport cause"),
        )
        .with_retryability(carina_core::provider_text::Retryability::Transient);
        let completion = provider.classify_read_back(
            &resource.id,
            AppliedIdentifier::new("bucket").unwrap(),
            Default::default(),
            Err(crate::read_model::AwsReadError::provider_for_test(error)),
            Default::default(),
        );
        let crate::provider::CreateCompletion::ReadBackPending { reason, .. } = completion else {
            panic!("transient read errors stay pending")
        };
        assert!(
            reason.detail().cause().is_some(),
            "read-back reason must retain its provider error: {reason:?}"
        );
        let pending = crate::provider::CreateCompletion::ReadBackPending {
            continuation: super::ReadBackContinuation {
                identifier: AppliedIdentifier::new("bucket").unwrap(),
                resource_type: "s3.Bucket".into(),
            },
            attributes: Default::default(),
            reason,
            missing_attributes: super::NonEmptyAttributeNames::try_from(vec!["bucket".into()])
                .unwrap(),
        };
        let super::ReadBackCompletion::Partial { reason, .. } =
            super::finish_final_read_back(pending)
        else {
            panic!("expected terminal partial")
        };
        assert!(reason.detail().cause().is_some());
        let reason =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(reason);
        assert!(reason.to_string().contains("transport cause"));
    }

    #[tokio::test]
    async fn local_read_back_errors_finish_partial_with_request_attributes_and_source() {
        use carina_core::provider::{AppliedIdentifier, ProviderError};
        use carina_core::resource::{ConcreteValue, Resource, Value};
        let provider = provider().await;
        let resource: Resource = Resource::with_provider("aws", "s3.Bucket", "test", None);
        let attributes = std::collections::HashMap::from([(
            "bucket".into(),
            Value::Concrete(ConcreteValue::String("bucket".into())),
        )]);
        for error in [
            ProviderError::invalid_input("invalid read model"),
            ProviderError::internal("read model conversion failed"),
            ProviderError::api_error_caused_by(
                "read decode failed",
                std::io::Error::other("throttling text is not a classification"),
            ),
        ] {
            let message =
                carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(
                    error.clone(),
                )
                .to_string();
            let completion = provider.classify_read_back(
                &resource.id,
                AppliedIdentifier::new("bucket").unwrap(),
                attributes.clone(),
                Err(crate::read_model::AwsReadError::provider_for_test(error)),
                Default::default(),
            );
            let crate::provider::CreateCompletion::Partial {
                identifier,
                attributes: actual,
                missing_attributes,
                reason,
            } = completion
            else {
                panic!("local read errors must finish partial immediately: {completion:?}")
            };
            assert_eq!(identifier.as_str(), "bucket");
            carina_core::assert_differ_eq!(actual, attributes);
            let mut expected = provider
                .resource_schema("s3.Bucket")
                .unwrap()
                .attributes()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            expected.sort();
            assert_eq!(Vec::<String>::from(missing_attributes), expected);
            assert!(reason.detail().cause().is_some());
            let reason =
                carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(
                    reason,
                );
            assert!(reason.to_string().contains(&message));
        }
    }

    #[test]
    fn predicate_uses_schema_enum_resolution() {
        use super::{ReadBackPredicate, ReadBackRequirement};
        use carina_core::resource::{ConcreteValue, Value};
        let requirement =
            ReadBackRequirement::new("domain_validation_options", ReadBackPredicate::AcmDnsDvo);
        let attributes = std::collections::HashMap::from([(
            "validation_method".into(),
            Value::Concrete(ConcreteValue::String("dns".into())),
        )]);
        let mut resource: carina_core::resource::Resource =
            carina_core::resource::Resource::with_provider("aws", "acm.Certificate", "test", None);
        resource.attributes = attributes.into_iter().collect();
        let schema = crate::test_resource_schema("acm.Certificate");
        assert!(
            requirement.applies(&resource, schema).is_err(),
            "raw DSL aliases must follow schema enum validation"
        );
    }
}
