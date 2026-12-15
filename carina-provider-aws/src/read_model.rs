//! Typed boundary for managed-resource and data-source reads.

#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use carina_core::provider::{
    AppliedIdentifier, AppliedState, ProviderError, ProviderResult, ReadOutcome,
};
use carina_core::resource::{
    ConcreteValue, ResourceId, SnapshotValue, State, StateValueLeaf, Value,
};
use carina_core::schema::{ResourceSchema, ValidatedResourceSchema};

use crate::error_helpers::{AwsSdkError, api_error_with_meta};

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
/// Built only by the own-read classifier from an SDK error of a call keyed on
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

    #[cfg(test)]
    pub(crate) fn new_for_test(id: ResourceId, error: ProviderError) -> Self {
        Self::new(id, error)
    }
}

/// Preserve absent and incomplete reads until the caller chooses its read policy.
#[derive(Debug)]
pub(crate) enum AwsReadError {
    Absent(ResourceAbsent),
    Incomplete(IncompleteRead),
    Provider(ProviderError),
}

/// Classify only errors from calls targeting the resource's own identifier.
pub(crate) fn classify_own_read_error<E>(
    id: &ResourceId,
    context: &'static str,
    err: AwsSdkError<E>,
    is_resource_absent: impl FnOnce(&E) -> bool,
) -> AwsReadError
where
    E: std::error::Error
        + crate::aws_operation::DecidedOperationError
        + aws_smithy_types::error::metadata::ProvideErrorMetadata
        + aws_smithy_types::retry::ProvideErrorKind
        + Send
        + Sync
        + 'static,
{
    let absent = err.as_service_error().is_some_and(is_resource_absent);
    let error = api_error_with_meta(context, err).for_resource(id.clone());
    if absent {
        AwsReadError::Absent(ResourceAbsent::new(id.clone(), error))
    } else {
        AwsReadError::Provider(error)
    }
}

impl From<ProviderError> for AwsReadError {
    fn from(error: ProviderError) -> Self {
        Self::Provider(error)
    }
}

impl From<IncompleteRead> for AwsReadError {
    fn from(error: IncompleteRead) -> Self {
        Self::Incomplete(error)
    }
}

impl AwsReadError {
    pub(crate) fn into_provider_error(self) -> ProviderError {
        match self {
            Self::Absent(ResourceAbsent { id, error }) => error.for_resource(id),
            Self::Incomplete(IncompleteRead { id, attribute }) => ProviderError::internal(format!(
                "AWS read omitted required canonical attribute {attribute}"
            ))
            .for_resource(id),
            Self::Provider(error) => error,
        }
    }

    fn for_resource(self, id: ResourceId) -> Self {
        match self {
            Self::Absent(mut absent) => {
                absent.error = absent.error.for_resource(id.clone());
                absent.id = id;
                Self::Absent(absent)
            }
            Self::Incomplete(error) => Self::Incomplete(IncompleteRead { id, ..error }),
            Self::Provider(error) => Self::Provider(error.for_resource(id)),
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
) -> ProviderResult<&'static ValidatedResourceSchema> {
    cache
        .get_or_init(|| build().validate().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| {
            ProviderError::internal(format!(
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
) -> ProviderResult<()> {
    let mut canonical = HashMap::with_capacity(attributes.len());
    for (name, value) in std::mem::take(attributes) {
        let attribute = schema.effective_attribute(&name).ok_or_else(|| {
            ProviderError::internal(format!(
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

    use super::validate_read_attributes;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn absent_error_preserves_its_type_and_details_when_rebound_to_a_resource() {
        use super::{AwsReadError, ResourceAbsent};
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
        let error = AwsReadError::Absent(ResourceAbsent::new(original, provider_error))
            .for_resource(rebound.clone());
        let AwsReadError::Absent(absent) = error else {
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
        let error = AwsReadError::Absent(absent).into_provider_error();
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
        use super::AwsReadError;
        use carina_core::provider::ProviderError;

        let error = AwsReadError::from(ProviderError::not_found("sub-configuration is absent"));
        assert!(matches!(
            error,
            AwsReadError::Provider(ProviderError::NotFound(_))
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
