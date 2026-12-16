//! Typed boundary for managed-resource and data-source reads.

#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use carina_core::provider::{
    AppliedIdentifier, AppliedState, ProviderError, ProviderResult, ReadOutcome,
};
use carina_core::provider_text::{ProviderContext, ProviderText};
use carina_core::resource::{
    ConcreteValue, ResourceId, SnapshotValue, State, StateValueLeaf, Value,
};
use carina_core::schema::{ResourceSchema, ValidatedResourceSchema};

use crate::aws_operation::{DecidedOperationError, DecidedSend};
use crate::error_helpers::{AwsSdkError, api_error_with_meta};

/// The resource whose applied identifier keys an AWS read request.
pub(crate) struct ReadScope<'a> {
    id: &'a ResourceId,
    identifier: &'a AppliedIdentifier,
}

impl<'a> ReadScope<'a> {
    pub(crate) fn new(id: &'a ResourceId, identifier: &'a AppliedIdentifier) -> Self {
        Self { id, identifier }
    }

    pub(crate) fn id(&self) -> &ResourceId {
        self.id
    }

    pub(crate) fn identifier(&self) -> &AppliedIdentifier {
        self.identifier
    }

    /// Build and send a call keyed on this resource's own applied identifier.
    pub(crate) async fn send<B, T>(
        &self,
        context: &'static str,
        absent_when: AbsentWhen<B::Error>,
        build: impl FnOnce(&AppliedIdentifier) -> B,
    ) -> Result<T, OwnReadFailure<B::Error>>
    where
        B: DecidedSend<(), Output = T>,
        B::Error: std::error::Error
            + DecidedOperationError
            + aws_smithy_types::error::metadata::ProvideErrorMetadata
            + aws_smithy_types::retry::ProvideErrorKind
            + Send
            + Sync
            + 'static,
    {
        DecidedSend::send(build(self.identifier), ())
            .await
            .map_err(|error| {
                let absent = error
                    .as_service_error()
                    .is_some_and(|error| absent_when.matches(error));
                Self::failure(self.id, context, absent, error)
            })
    }

    /// Confirm batch absence with scoped probes before fixing the failure kind.
    pub(crate) async fn send_confirmed<B, T, F>(
        &self,
        context: &'static str,
        absent_when: AbsentWhen<B::Error>,
        build: impl FnOnce(&AppliedIdentifier) -> B,
        confirm_absent: impl FnOnce() -> F,
    ) -> Result<T, OwnReadFailure<B::Error>>
    where
        B: DecidedSend<(), Output = T>,
        B::Error: std::error::Error
            + DecidedOperationError
            + aws_smithy_types::error::metadata::ProvideErrorMetadata
            + aws_smithy_types::retry::ProvideErrorKind
            + Send
            + Sync
            + 'static,
        F: std::future::Future<Output = Result<bool, OwnReadFailure<B::Error>>>,
    {
        match DecidedSend::send(build(self.identifier), ()).await {
            Ok(output) => Ok(output),
            Err(error) => {
                let absent = error
                    .as_service_error()
                    .is_some_and(|error| absent_when.matches(error));
                let absent = absent && confirm_absent().await?;
                Err(Self::failure(self.id, context, absent, error))
            }
        }
    }

    /// Related entities cannot prove that this resource itself is absent.
    pub(crate) async fn send_related<B, T>(
        &self,
        context: &'static str,
        build: impl FnOnce() -> B,
    ) -> Result<T, OwnReadFailure<B::Error>>
    where
        B: DecidedSend<(), Output = T>,
        B::Error: std::error::Error
            + DecidedOperationError
            + aws_smithy_types::error::metadata::ProvideErrorMetadata
            + aws_smithy_types::retry::ProvideErrorKind
            + Send
            + Sync
            + 'static,
    {
        self.send(context, AbsentWhen::never(), |_| build()).await
    }

    fn failure<E>(
        id: &ResourceId,
        context: &'static str,
        absent: bool,
        error: AwsSdkError<E>,
    ) -> OwnReadFailure<E> {
        OwnReadFailure(Box::new(OwnReadFailureInner {
            id: id.clone(),
            context,
            absent,
            error,
        }))
    }
}

/// Evidence that a service error means the resource itself no longer exists.
pub(crate) struct AbsentWhen<E>(AbsentWhenKind<E>);

enum AbsentWhenKind<E> {
    Never,
    Code(&'static str),
    Service(fn(&E) -> bool),
}

impl<E> AbsentWhen<E> {
    pub(crate) fn never() -> Self {
        Self(AbsentWhenKind::Never)
    }

    pub(crate) fn code(code: &'static str) -> Self {
        Self(AbsentWhenKind::Code(code))
    }

    pub(crate) fn service(predicate: fn(&E) -> bool) -> Self {
        Self(AbsentWhenKind::Service(predicate))
    }
}

impl<E: aws_smithy_types::error::metadata::ProvideErrorMetadata> AbsentWhen<E> {
    fn matches(&self, error: &E) -> bool {
        match self.0 {
            AbsentWhenKind::Never => false,
            AbsentWhenKind::Code(code) => error.code() == Some(code),
            AbsentWhenKind::Service(predicate) => predicate(error),
        }
    }
}

/// A failed scoped send, with its absence decision fixed before conversion.
/// Private fields and ReadScope's private constructor prevent other modules
/// from wrapping an arbitrary SDK error or changing the absence decision.
#[derive(Debug)]
pub(crate) struct OwnReadFailure<E>(Box<OwnReadFailureInner<E>>);

#[derive(Debug)]
struct OwnReadFailureInner<E> {
    id: ResourceId,
    context: &'static str,
    absent: bool,
    error: AwsSdkError<E>,
}

impl<E> OwnReadFailure<E> {
    pub(crate) fn sdk_error(&self) -> &AwsSdkError<E> {
        &self.0.error
    }
}

mod local_cause {
    pub trait Sealed {}
}

/// Only explicitly admitted non-SDK errors can be causes of local read failures.
pub(crate) trait LocalCause:
    local_cause::Sealed + std::error::Error + Send + Sync + 'static
{
}

impl local_cause::Sealed for crate::services::iam::role::IamPolicyDecodeError {}
impl LocalCause for crate::services::iam::role::IamPolicyDecodeError {}
impl local_cause::Sealed for crate::services::sqs::queue::SqsAttributeDecodeError {}
impl LocalCause for crate::services::sqs::queue::SqsAttributeDecodeError {}
impl local_cause::Sealed for crate::services::route53::record_set::RecordSetIdentityError {}
impl LocalCause for crate::services::route53::record_set::RecordSetIdentityError {}

/// Decode, schema, and invariant failures, with no SDK/ProviderError constructor.
#[derive(Debug)]
pub(crate) struct LocalReadError {
    error: ProviderError,
}

impl LocalReadError {
    #[allow(dead_code)]
    pub(crate) fn invalid_input(message: impl Into<ProviderText>) -> Self {
        Self {
            error: ProviderError::invalid_input(message),
        }
    }

    pub(crate) fn invalid_input_caused_by(
        message: impl Into<ProviderContext>,
        cause: impl LocalCause,
    ) -> Self {
        Self {
            error: ProviderError::invalid_input_caused_by(message, cause),
        }
    }

    pub(crate) fn internal(message: impl Into<ProviderText>) -> Self {
        Self {
            error: ProviderError::internal(message),
        }
    }

    pub(crate) fn api_error(message: impl Into<ProviderText>) -> Self {
        Self {
            error: ProviderError::api_error(message),
        }
    }

    pub(crate) fn api_error_caused_by(
        message: impl Into<ProviderContext>,
        cause: impl LocalCause,
    ) -> Self {
        Self {
            error: ProviderError::api_error_caused_by(message, cause),
        }
    }

    pub(crate) fn for_resource(mut self, id: ResourceId) -> Self {
        self.error = self.error.for_resource(id);
        self
    }

    pub(crate) fn into_provider_error(self) -> ProviderError {
        self.error
    }
}

impl From<LocalReadError> for ProviderError {
    fn from(error: LocalReadError) -> Self {
        error.into_provider_error()
    }
}

/// Require available values before crossing into the provider's live-value APIs.
pub(crate) fn live_attributes(
    id: &ResourceId,
    attributes: &BTreeMap<String, SnapshotValue>,
) -> ProviderResult<HashMap<String, Value>> {
    attributes
        .iter()
        .map(|(name, value)| {
            value
                .to_value_at(format!("{id}.{name}"))
                .map(|value| (name.clone(), value))
                .map_err(|error| {
                    ProviderError::invalid_input_caused_by(
                        "historical value is unavailable to the AWS provider",
                        error,
                    )
                    .for_resource(id.clone())
                })
        })
        .collect()
}

pub(crate) mod sealed {
    pub trait Sealed {}
}

/// A required canonical field was absent from the read response.
#[derive(Debug)]
pub(crate) struct IncompleteRead {
    pub(crate) id: ResourceId,
    pub(crate) attribute: &'static str,
}

/// The resource identified by the read's own identifier no longer exists.
/// Built only by the scoped failure conversion from an SDK error of a call keyed on
/// that identifier; never from a sub-configuration being absent.
#[derive(Debug)]
pub(crate) struct ResourceAbsent {
    id: ResourceId,
    error: ProviderError,
}

impl ResourceAbsent {
    fn new(id: ResourceId, error: ProviderError) -> Self {
        Self { id, error }
    }
}

/// Preserve absent and incomplete reads until the caller chooses its read policy.
/// Only scoped SDK failures, incomplete models, and local failures can enter.
#[derive(Debug)]
pub(crate) struct AwsReadError {
    kind: ReadErrorKind,
}

#[derive(Debug)]
enum ReadErrorKind {
    Absent(ResourceAbsent),
    Incomplete(IncompleteRead),
    Provider(ProviderError),
}

/// Borrow the read classification without exposing error construction.
#[derive(Debug)]
pub(crate) enum AwsReadErrorKind<'a> {
    Absent,
    Incomplete,
    Provider(&'a ProviderError),
}

impl<E> From<OwnReadFailure<E>> for AwsReadError
where
    E: std::error::Error
        + DecidedOperationError
        + aws_smithy_types::error::metadata::ProvideErrorMetadata
        + aws_smithy_types::retry::ProvideErrorKind
        + Send
        + Sync
        + 'static,
{
    fn from(failure: OwnReadFailure<E>) -> Self {
        let OwnReadFailureInner {
            id,
            context,
            absent,
            error,
        } = *failure.0;
        let error = api_error_with_meta(context, error).for_resource(id.clone());
        let kind = if absent {
            ReadErrorKind::Absent(ResourceAbsent::new(id, error))
        } else {
            ReadErrorKind::Provider(error)
        };
        Self { kind }
    }
}

impl From<LocalReadError> for AwsReadError {
    fn from(error: LocalReadError) -> Self {
        Self {
            kind: ReadErrorKind::Provider(error.into_provider_error()),
        }
    }
}

impl From<IncompleteRead> for AwsReadError {
    fn from(error: IncompleteRead) -> Self {
        Self {
            kind: ReadErrorKind::Incomplete(error),
        }
    }
}

impl AwsReadError {
    pub(crate) fn kind(&self) -> AwsReadErrorKind<'_> {
        match &self.kind {
            ReadErrorKind::Absent(_) => AwsReadErrorKind::Absent,
            ReadErrorKind::Incomplete(_) => AwsReadErrorKind::Incomplete,
            ReadErrorKind::Provider(error) => AwsReadErrorKind::Provider(error),
        }
    }

    pub(crate) fn into_provider_error(self) -> ProviderError {
        match self.kind {
            ReadErrorKind::Absent(ResourceAbsent { id, error }) => error.for_resource(id),
            ReadErrorKind::Incomplete(IncompleteRead { id, attribute }) => ProviderError::internal(
                format!("AWS read omitted required canonical attribute {attribute}"),
            )
            .for_resource(id),
            ReadErrorKind::Provider(error) => error,
        }
    }

    fn for_resource(self, id: ResourceId) -> Self {
        let kind = match self.kind {
            ReadErrorKind::Absent(mut absent) => {
                absent.error = absent.error.for_resource(id.clone());
                absent.id = id;
                ReadErrorKind::Absent(absent)
            }
            ReadErrorKind::Incomplete(error) => {
                ReadErrorKind::Incomplete(IncompleteRead { id, ..error })
            }
            ReadErrorKind::Provider(error) => ReadErrorKind::Provider(error.for_resource(id)),
        };
        Self { kind }
    }

    #[cfg(test)]
    pub(crate) fn absent_for_test(id: ResourceId, error: ProviderError) -> Self {
        Self {
            kind: ReadErrorKind::Absent(ResourceAbsent { id, error }),
        }
    }

    #[cfg(test)]
    pub(crate) fn provider_for_test(error: ProviderError) -> Self {
        Self {
            kind: ReadErrorKind::Provider(error),
        }
    }
}

/// Implemented only by generated exhaustive read-model structs.
pub(crate) trait ManagedReadModel: sealed::Sealed {
    fn into_attributes(self) -> Result<HashMap<String, Value>, AwsReadError>;
}

/// Implemented only by generated exhaustive data-source read-model structs.
pub(crate) trait DataSourceReadModel: sealed::Sealed {
    fn into_attributes(self) -> ProviderResult<HashMap<String, Value>>;
}

/// Require a typed SDK-extracted value that the canonical model cannot omit.
pub(crate) fn require_read_value(
    id: &ResourceId,
    value: Option<Value>,
    name: &'static str,
) -> Result<Value, IncompleteRead> {
    value.ok_or_else(|| IncompleteRead {
        id: id.clone(),
        attribute: name,
    })
}

pub(crate) fn empty_map_value() -> Value {
    Value::Concrete(carina_core::resource::ConcreteValue::Map(
        indexmap::IndexMap::new(),
    ))
}

/// Materialize a resource attribute that is canonically observable through
/// the provider's applied identifier even when the AWS response body omits it.
pub(crate) fn applied_identifier_value(identifier: &AppliedIdentifier) -> Value {
    Value::Concrete(ConcreteValue::String(
        identifier.as_str().to_string().into(),
    ))
}

/// The sole managed-read boundary that turns an exhaustive typed model into
/// core's attribute map.
pub(crate) fn found_managed_read(
    id: &ResourceId,
    identifier: &AppliedIdentifier,
    model: impl ManagedReadModel,
) -> Result<ReadOutcome, AwsReadError> {
    let attributes = model
        .into_attributes()
        .map_err(|error| error.for_resource(id.clone()))?;
    Ok(ReadOutcome::found(AppliedState::from_identifier(
        id.clone(),
        identifier.clone(),
        attributes,
    )))
}

/// The sole data-source boundary that turns an exhaustive typed model into
/// core's generic state representation.
pub(crate) fn found_data_source_read(
    id: &ResourceId,
    identifier: Option<&str>,
    model: impl DataSourceReadModel,
) -> ProviderResult<State> {
    let attributes = model
        .into_attributes()
        .map_err(|error| error.for_resource(id.clone()))?;
    let state = State::existing(id.clone(), attributes);
    Ok(match identifier {
        Some(identifier) => state.with_identifier(identifier),
        None => state,
    })
}

/// Confine partial-success and diagnostic construction from a raw map to the
/// same audited module as successful typed reads.
pub(crate) fn partial_applied_state<P: StateValueLeaf>(
    id: ResourceId,
    identifier: AppliedIdentifier,
    attributes: impl IntoIterator<Item = (String, Value<P>)>,
) -> AppliedState {
    let attributes = State::existing(id.clone(), attributes)
        .to_snapshot()
        .attributes;
    AppliedState::from_snapshot_parts(id, identifier, attributes)
}

#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn test_existing_state(id: ResourceId, attributes: HashMap<String, Value>) -> State {
    State::existing(id, attributes)
}

#[cfg(test)]
pub(crate) fn test_applied_state(
    id: ResourceId,
    identifier: AppliedIdentifier,
    attributes: HashMap<String, Value>,
) -> AppliedState {
    AppliedState::from_identifier(id, identifier, attributes)
}

/// Build a state with a duration outside the protocol's integer domain to
/// verify protocol-boundary error handling without exposing a general raw-map
/// constructor outside this module.
#[doc(hidden)]
#[cfg(all(not(target_arch = "wasm32"), debug_assertions))]
pub fn out_of_range_duration_applied_state_for_protocol_test() -> AppliedState {
    AppliedState::from_identifier(
        ResourceId::with_provider_identity("aws", "test.OutOfRangeDurationOutput", "fixture", None),
        AppliedIdentifier::new("provider-id").expect("fixture identifier must be non-empty"),
        HashMap::from([(
            "value".to_string(),
            Value::Concrete(ConcreteValue::Duration(std::time::Duration::from_secs(
                u64::MAX,
            ))),
        )]),
    )
}

/// Return the one validated schema instance used by a generated read model.
pub(crate) fn cached_validated_read_schema(
    resource_type: &str,
    cache: &'static OnceLock<Result<ValidatedResourceSchema, String>>,
    build: impl FnOnce() -> ResourceSchema,
) -> Result<&'static ValidatedResourceSchema, LocalReadError> {
    cache
        .get_or_init(|| build().validate().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| {
            LocalReadError::internal(format!(
                "generated read schema for {resource_type} is invalid: {error}"
            ))
        })
}

/// Canonicalize every generated `Value` field against the same cached schema
/// the differ consumes, and reject attributes that the generated model should
/// not have been able to emit.
///
/// Values returned by AWS are deliberately not validated here. AWS can add a
/// new enum variant before the pinned Smithy model learns about it, and a read
/// must preserve that value rather than making refresh impossible.
pub(crate) fn validate_read_attributes(
    resource_type: &str,
    schema: &ValidatedResourceSchema,
    attributes: &mut HashMap<String, Value>,
) -> Result<(), LocalReadError> {
    let mut canonical = HashMap::with_capacity(attributes.len());
    for (name, value) in std::mem::take(attributes) {
        let attribute = schema.effective_attribute(&name).ok_or_else(|| {
            LocalReadError::internal(format!(
                "generated {resource_type} read model emitted unknown attribute {name}"
            ))
        })?;
        if let Some(value) = attribute.canonicalize_state(value).into_present() {
            canonical.insert(name, value);
        }
    }
    *attributes = canonical;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use carina_core::resource::{ConcreteValue, Value};

    use super::{AwsReadErrorKind, validate_read_attributes};

    #[test]
    fn typed_read_error_constructors() {
        use super::{AwsReadError, IncompleteRead, LocalReadError, OwnReadFailure};
        use carina_aws_types::sdk::s3::operation::get_bucket_tagging::GetBucketTaggingError;
        use carina_core::provider::ProviderError;
        use carina_core::resource::ResourceId;

        // These are the only three production conversions into AwsReadError.
        // Compile-fail contracts (crate-private doctests are not executed):
        // AwsReadError::from(ProviderError::internal("raw provider error"))
        // cannot compile because From<ProviderError> is not implemented.
        // Outside this module, OwnReadFailure(...)
        // and AwsReadError { kind: ... } cannot compile: their fields and
        // ReadScope::failure are private. LocalCause is sealed and admits
        // neither ProviderError nor SdkError.
        let _: fn(OwnReadFailure<GetBucketTaggingError>) -> AwsReadError = AwsReadError::from;
        let _: fn(IncompleteRead) -> AwsReadError = AwsReadError::from;
        let _: fn(LocalReadError) -> AwsReadError = AwsReadError::from;

        let id = ResourceId::with_provider_identity("aws", "s3.Bucket", "test", None);
        let incomplete = AwsReadError::from(IncompleteRead {
            id: id.clone(),
            attribute: "bucket",
        });
        assert!(matches!(incomplete.kind(), AwsReadErrorKind::Incomplete));
        let local = AwsReadError::from(
            LocalReadError::invalid_input("invalid local read value").for_resource(id),
        );
        assert!(matches!(
            local.kind(),
            AwsReadErrorKind::Provider(ProviderError::InvalidInput(_))
        ));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn never_read_preserves_a_404_not_found_error_and_its_metadata() {
        use super::{AbsentWhen, AwsReadError, ReadScope};
        use carina_core::provider::{AppliedIdentifier, ProviderError};
        use carina_core::resource::ResourceId;
        use carina_core::test_utils::provider_text::BindProviderText;

        let (provider, connector) = crate::test_http::provider_with_responses([
            crate::test_http::Response::new(
                404,
                "<Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist</Message></Error>",
            )
            .header("x-amz-request-id", "test-request")
            .method("GET")
            .uri_contains("tagging"),
        ]);
        let id = ResourceId::with_provider_identity("aws", "s3.Bucket", "test", None);
        let identifier = AppliedIdentifier::new("missing-bucket").unwrap();
        let failure = ReadScope::new(&id, &identifier)
            .send(
                "Failed to read bucket tagging",
                AbsentWhen::never(),
                |own_identifier| {
                    assert_eq!(own_identifier, &identifier);
                    provider
                        .s3_client
                        .get_bucket_tagging()
                        .bucket(own_identifier.as_str())
                },
            )
            .await
            .expect_err("the scoped read must preserve the SDK failure");
        connector.assert_finished();
        let error = AwsReadError::from(failure);
        assert!(
            matches!(error.kind(), AwsReadErrorKind::Provider(_)),
            "never() must keep a provider error: {error:?}"
        );
        let error = error.into_provider_error();
        assert!(matches!(&error, ProviderError::NotFound(_)));
        assert_eq!(
            error
                .detail()
                .resource_id
                .as_ref()
                .map(|id| id.as_resource_id()),
            Some(&id)
        );
        let wire = error.into_host_for_test().to_wire();
        assert_eq!(wire.message, "Failed to read bucket tagging");
        assert_eq!(wire.code.as_deref(), Some("NoSuchBucket"));
        assert_eq!(wire.operation.as_deref(), Some("s3.GetBucketTagging"));
        assert_eq!(wire.status, Some(404));
        assert_eq!(wire.request_id.as_deref(), Some("test-request"));
        assert!(
            wire.cause
                .unwrap()
                .contains("The specified bucket does not exist")
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn absence_requires_an_own_read_and_a_matching_policy() {
        use super::{AbsentWhen, AwsReadError, ReadScope};
        use carina_aws_types::sdk::s3::error::ProvideErrorMetadata;
        use carina_aws_types::sdk::s3::operation::get_bucket_tagging::GetBucketTaggingError;
        use carina_core::provider::AppliedIdentifier;
        use carina_core::resource::ResourceId;

        let missing = crate::test_http::Response::new(
            404,
            "<Error><Code>NoSuchBucket</Code><Message>missing bucket</Message></Error>",
        )
        .method("GET")
        .uri_contains("tagging");
        let (provider, connector) = crate::test_http::provider_with_responses(vec![missing; 4]);
        let id = ResourceId::with_provider_identity("aws", "s3.Bucket", "test", None);
        let identifier = AppliedIdentifier::new("own-bucket").unwrap();
        let scope = ReadScope::new(&id, &identifier);
        for (policy, absent) in [
            (AbsentWhen::code("NoSuchBucket"), true),
            (
                AbsentWhen::service(|error: &GetBucketTaggingError| {
                    error.code() == Some("NoSuchBucket")
                }),
                true,
            ),
            (AbsentWhen::code("NoSuchTagSet"), false),
        ] {
            let failure = scope
                .send("Failed to read bucket tagging", policy, |identifier| {
                    provider
                        .s3_client
                        .get_bucket_tagging()
                        .bucket(identifier.as_str())
                })
                .await
                .expect_err("scripted missing bucket");
            let error = AwsReadError::from(failure);
            assert_eq!(
                matches!(error.kind(), AwsReadErrorKind::Absent),
                absent,
                "{error:?}"
            );
        }
        let related = scope
            .send_related("Failed to read related bucket tagging", || {
                provider
                    .s3_client
                    .get_bucket_tagging()
                    .bucket("related-bucket")
            })
            .await
            .expect_err("scripted missing related bucket");
        assert!(matches!(
            AwsReadError::from(related).kind(),
            AwsReadErrorKind::Provider(_)
        ));
        connector.assert_finished();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn absent_error_preserves_its_type_and_details_when_rebound_to_a_resource() {
        use super::{AwsReadError, ReadErrorKind};
        use carina_core::provider::ProviderError;
        use carina_core::resource::ResourceId;
        use carina_core::test_utils::provider_text::BindProviderText;

        let original = ResourceId::with_provider_identity("aws", "s3.Bucket", "original", None);
        let rebound = ResourceId::with_provider_identity("aws", "s3.Bucket", "rebound", None);
        let provider_error = ProviderError::not_found_caused_by(
            "Failed to read bucket tagging",
            std::io::Error::other("The specified bucket does not exist"),
        )
        .with_operation("s3.GetBucketTagging")
        .with_status(404)
        .with_code("NoSuchBucket")
        .with_request_id("test-request")
        .for_resource(original.clone());
        let error =
            AwsReadError::absent_for_test(original, provider_error).for_resource(rebound.clone());
        let ReadErrorKind::Absent(absent) = &error.kind else {
            panic!("rebinding must preserve typed absence");
        };
        assert_eq!(absent.id, rebound);
        assert_eq!(
            absent
                .error
                .detail()
                .resource_id
                .as_ref()
                .map(|id| id.as_resource_id()),
            Some(&rebound)
        );
        let error = error.into_provider_error();
        assert_eq!(
            error
                .detail()
                .resource_id
                .as_ref()
                .map(|id| id.as_resource_id()),
            Some(&rebound)
        );
        assert!(matches!(error, ProviderError::NotFound(_)));
        let error = error.into_host_for_test();
        let wire = error.to_wire();
        assert_eq!(wire.message, "Failed to read bucket tagging");
        assert_eq!(wire.operation.as_deref(), Some("s3.GetBucketTagging"));
        assert_eq!(wire.status, Some(404));
        assert_eq!(wire.code.as_deref(), Some("NoSuchBucket"));
        assert_eq!(wire.request_id.as_deref(), Some("test-request"));
        assert!(
            wire.cause
                .unwrap()
                .contains("The specified bucket does not exist")
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn provider_not_found_does_not_imply_typed_resource_absence() {
        use super::{AwsReadError, ReadErrorKind};
        use carina_core::provider::ProviderError;

        // Exercise the private classification independently of SDK transport.
        let error = AwsReadError {
            kind: ReadErrorKind::Provider(ProviderError::not_found("sub-configuration is absent")),
        };
        assert!(matches!(
            error.kind(),
            AwsReadErrorKind::Provider(ProviderError::NotFound(_))
        ));
    }

    #[test]
    fn aws_enum_value_newer_than_the_schema_is_preserved() {
        let schema = crate::schemas::generated::acm::certificate::acm_certificate_config()
            .schema
            .validate()
            .expect("generated ACM schema");
        let future_value = Value::Concrete(ConcreteValue::String(
            "POST_QUANTUM_2048".to_string().into(),
        ));
        let mut attributes = HashMap::from([("key_algorithm".to_string(), future_value.clone())]);

        validate_read_attributes("acm.Certificate", &schema, &mut attributes)
            .expect("AWS-returned values must not be rejected by the pinned schema");

        assert_eq!(attributes.get("key_algorithm"), Some(&future_value));
    }
}
