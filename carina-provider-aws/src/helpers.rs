//! Shared helper functions for the AWS provider.
//!
//! These reduce boilerplate across EC2 (and other) service implementations.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use aws_smithy_runtime_api::client::result::SdkError;
use aws_smithy_types::error::metadata::ProvideErrorMetadata;
use aws_smithy_types::retry::ProvideErrorKind;
use carina_aws_types::sdk::ec2::types::{ResourceType, Tag, TagSpecification};
use tokio::time::sleep;

use carina_aws_types::{FinalAttempt, Idempotency, SendClassification, Transience};
use carina_core::provider::{
    AppliedIdentifier, PatchOp, ProviderError, ProviderResult, UpdatePatch,
};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, EnumAttrError, NoPlaceholder, Resource, ResourceId,
    SnapshotState, SnapshotValue, Value,
};
use carina_core::schema::CompiledResourceSchema;

use crate::aws_operation::{
    AwsOperation, ClientToken, DecidedSend, EC2_CREATE_TOKEN_TAG, NoToken, TokenBearing,
    TokenOperation, WithToken,
};
use crate::ec2_tags::value_to_ec2_tags;
use crate::error_helpers::SendFailure;

/// Validate an identifier returned by an AWS create API before it can cross a
/// managed-resource boundary.
pub(crate) fn applied_identifier(
    id: &ResourceId,
    operation: &'static str,
    identifier: impl Into<String>,
) -> ProviderResult<AppliedIdentifier> {
    AppliedIdentifier::new(identifier).map_err(|_| {
        ProviderError::api_error(format!(
            "{operation} returned an empty provider identifier for {id}"
        ))
        .for_resource(id.clone())
        .with_operation(operation)
    })
}

/// Check the wire width before passing a user integer to an SDK builder.
/// The `clippy::cast_possible_truncation` deny lint enforces use of this helper.
pub(crate) fn sdk_i32(id: &ResourceId, field: &str, value: i64) -> ProviderResult<i32> {
    i32::try_from(value).map_err(|_| {
        ProviderError::invalid_input(format!("{field} must be in -2147483648..=2147483647"))
            .for_resource(id.clone())
    })
}

/// Borrow a `Value` as `&str` if it is a concrete string, otherwise `None`.
pub fn value_as_str(v: &Value) -> Option<&str> {
    if let Value::Concrete(ConcreteValue::String(s)) = v {
        Some(s.expose_plaintext())
    } else {
        None
    }
}

/// Extract an optional concrete integer attribute, rejecting a present value
/// with a different shape instead of silently dropping it from the AWS
/// request.
#[cfg(test)]
pub(crate) fn optional_int_attr(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    attr_name: &str,
) -> ProviderResult<Option<i64>> {
    match resource.get_attr(attr_name) {
        Some(Value::Concrete(ConcreteValue::Int(value))) => Ok(Some(*value)),
        None => Ok(None),
        Some(_) => Err(
            ProviderError::invalid_input(format!("{attr_name} must be an integer"))
                .for_resource(resource.id.clone()),
        ),
    }
}

pub(crate) fn enum_attr_error(id: &ResourceId, error: EnumAttrError) -> ProviderError {
    ProviderError::invalid_input_caused_by("rejected enum attribute value", error)
        .for_resource(id.clone())
}

/// Required-attribute wrapper around [`optional_enum_attr`]. Returns the
/// AWS API canonical spelling, or `ProviderError::invalid_input`
/// when the attribute is absent or carries a non-enum-shaped value.
#[cfg(test)]
pub fn require_enum_attr(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    schema: &CompiledResourceSchema,
    attr_name: &str,
) -> ProviderResult<String> {
    optional_enum_attr(resource, schema, attr_name)?
        .map(str::to_string)
        .ok_or_else(|| {
            ProviderError::invalid_input(format!("{} is required", attr_name))
                .for_resource(resource.id.clone())
        })
}

/// Return the AWS API canonical spelling for an optional top-level enum.
#[cfg(test)]
pub fn optional_enum_attr<'a>(
    resource: &'a Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    schema: &'a CompiledResourceSchema,
    attr_name: &str,
) -> ProviderResult<Option<&'a str>> {
    resource
        .get_enum_attr(schema, attr_name)
        .map(|attr| attr.map(|attr| attr.api_value()))
        .map_err(|error| enum_attr_error(&resource.id, error))
}

/// Return the `bool` value of a top-level `Bool`-typed attribute.
/// Returns `None` if the attribute is absent or carries any other
/// `Value` shape. Sibling of [`optional_enum_attr`] /
/// [`value_as_str`]; closes the symmetric top-level helper set for
/// Bool reads (carina-rs/carina-provider-aws#451).
#[cfg(test)]
pub(crate) fn optional_bool_attr(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    attr_name: &str,
) -> Option<bool> {
    match resource.get_attr(attr_name)? {
        Value::Concrete(ConcreteValue::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// Return the AWS API canonical spelling for a schema-typed enum
/// attribute that lives inside a nested struct attribute (the
/// `Map`-shaped value at `struct_attr`). Accepts the literal `String`
/// shape used by the guest wire and the native host's `CanonicalEnum`
/// shape, matching [`optional_enum_attr`].
///
/// Returns `Ok(None)` when the outer struct attribute or field is absent.
/// Schema mismatches and present invalid values are returned as errors. The
/// carina-rs/carina-provider-aws#441
/// / #442 failure mode was the provider reading a struct field at top
/// level (`resource.get_attr("dns_support")`) rather than from inside
/// its parent struct (`resource.get_attr("options")` -> Map ->
/// `m.get("dns_support")`).
pub(crate) fn optional_enum_struct_field<'a>(
    resource: &'a Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    schema: &'a CompiledResourceSchema,
    struct_attr: &str,
    field_name: &str,
) -> ProviderResult<Option<&'a str>> {
    resource
        .get_enum_struct_field(schema, struct_attr, field_name)
        .map(|attr| attr.map(|attr| attr.api_value()))
        .map_err(|error| enum_attr_error(&resource.id, error))
}

/// Return the `i64` value of an `Int`-typed field inside the nested
/// struct attribute `struct_attr`. Same shape contract as
/// [`optional_enum_struct_field`] (outer attribute must be a `Map`; missing
/// outer/field returns `None`), narrowed to a single `Value` shape:
/// `ConcreteValue::Int`. Anything else returns `None`.
///
/// Sibling of [`optional_enum_struct_field`]. The wider-shape variants
/// the carina-core canonicalize pipeline could in principle produce
/// (e.g. a Deferred unknown) are intentionally rejected — schema-typed
/// `Int` attributes do not have a canonical-enum form to absorb, so
/// there is nothing analogous to the three-variant enum coverage.
/// carina-rs/carina-provider-aws#441 / #442.
pub(crate) fn optional_int_struct_field(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    struct_attr: &str,
    field_name: &str,
) -> Option<i64> {
    let Some(Value::Concrete(ConcreteValue::Map(m))) = resource.get_attr(struct_attr) else {
        return None;
    };
    match m.get(field_name)? {
        Value::Concrete(ConcreteValue::Int(i)) => Some(*i),
        _ => None,
    }
}

/// Return the `bool` value of a `Bool`-typed field inside the nested
/// struct attribute `struct_attr`. Same shape contract as
/// [`optional_enum_struct_field`]: outer must be a `Map`, missing
/// outer/field/wrong-shape returns `None`. Narrowed to a single
/// `Value` shape: `ConcreteValue::Bool`.
///
/// Sibling of [`optional_enum_struct_field`] /
/// [`optional_int_struct_field`] /
/// [`optional_string_list_struct_field`] /
/// [`optional_string_struct_field`]. carina-rs/carina-provider-aws#445.
pub(crate) fn optional_bool_struct_field(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    struct_attr: &str,
    field_name: &str,
) -> Option<bool> {
    let Some(Value::Concrete(ConcreteValue::Map(m))) = resource.get_attr(struct_attr) else {
        return None;
    };
    match m.get(field_name)? {
        Value::Concrete(ConcreteValue::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// Return the `&str` value of a plain-`String`-typed field inside the
/// nested struct attribute `struct_attr`. Same shape contract as
/// [`optional_enum_struct_field`]: outer must be a `Map`, missing
/// outer/field/wrong-shape returns `None`. Narrowed to
/// `ConcreteValue::String` only - DO NOT use for enum-shaped fields;
/// use [`optional_enum_struct_field`] for those so the native
/// `CanonicalEnum` value produced by the host is not silently dropped.
///
/// carina-rs/carina-provider-aws#445 added this helper as the
/// symmetric sibling of [`optional_bool_struct_field`] to close the
/// nested-struct-field helper set; `#[allow(dead_code)]` because no
/// current resource has a plain-`String` child inside a nested struct
/// attribute. The helper is exercised by unit tests; do not remove
/// when grepping for unused functions.
#[allow(dead_code)]
pub(crate) fn optional_string_struct_field<'a>(
    resource: &'a Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    struct_attr: &str,
    field_name: &str,
) -> Option<&'a str> {
    let Some(Value::Concrete(ConcreteValue::Map(m))) = resource.get_attr(struct_attr) else {
        return None;
    };
    match m.get(field_name)? {
        Value::Concrete(ConcreteValue::String(s)) => Some(s.expose_plaintext()),
        _ => None,
    }
}

/// Return the `Vec<String>` value of a `List<String>`-typed field
/// inside the nested struct attribute `struct_attr`. Accepts both
/// `ConcreteValue::StringList` (the canonical shape after carina-core
/// `canonicalize_resources_with_schemas` resolves a
/// `string_or_list_of_strings` attribute) and `ConcreteValue::List` of
/// `ConcreteValue::String` (the parser-emitted shape before
/// canonicalization). Anything else, including a list with any
/// non-`String` element, returns `None`.
///
/// Same shape contract as [`optional_enum_struct_field`] for the outer
/// `Map`. Sibling of [`optional_enum_struct_field`] /
/// [`optional_int_struct_field`]; the `List<NonString>` case is
/// intentionally rejected — schema-typed `List<String>` is the only
/// inner-list shape this PR's seam covers, and a non-string element
/// indicates schema/value mismatch upstream.
/// carina-rs/carina-provider-aws#441 / #442.
pub(crate) fn optional_string_list_struct_field(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    struct_attr: &str,
    field_name: &str,
) -> Option<Vec<String>> {
    let Some(Value::Concrete(ConcreteValue::Map(m))) = resource.get_attr(struct_attr) else {
        return None;
    };
    match m.get(field_name)? {
        Value::Concrete(ConcreteValue::StringList(items)) => Some(
            items
                .iter()
                .map(|item| item.expose_plaintext().to_string())
                .collect(),
        ),
        Value::Concrete(ConcreteValue::List(items)) => items
            .iter()
            .map(|item| match item {
                Value::Concrete(ConcreteValue::String(s)) => Some(s.expose_plaintext().to_string()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// Build the create-time EC2 tags, including the provider discovery token.
pub(crate) fn build_tag_specification_with_create_token(
    tags: Option<&Value>,
    resource_type: ResourceType,
    token: &ClientToken,
) -> TagSpecification {
    let mut tag_spec = TagSpecification::builder().resource_type(resource_type);
    if let Some(tags) = tags {
        for tag in value_to_ec2_tags(tags) {
            tag_spec = tag_spec.tags(tag);
        }
    }
    tag_spec
        .tags(
            Tag::builder()
                .key(EC2_CREATE_TOKEN_TAG)
                .value(token.as_str())
                .build(),
        )
        .build()
}

/// Result of one resource-state describe call during creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatePoll<T> {
    /// The resource is still transitioning.
    Pending,
    /// The resource reached the desired state and produced its completion value.
    Ready(T),
    /// The resource reached a terminal failure state.
    Failed,
}

/// Result of one resource-state describe call during deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletePoll {
    /// The resource is still transitioning.
    Pending,
    /// The resource no longer exists.
    Gone,
}

/// Exponential-backoff retry budget for [`retry_aws_operation`].
///
/// All AWS calls in this provider share a single policy
/// ([`RetryPolicy::default`]) rather than per-call-site magic numbers,
/// so the retry budget is tuned in one place. The fields are named so a
/// call site reads as intent, not as two unlabeled integers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetryPolicy {
    /// Maximum number of attempts, including the first.
    max_attempts: u32,
    /// Delay before the first retry; doubles each subsequent attempt.
    initial_delay_secs: u64,
    /// Upper bound on any single backoff delay.
    max_delay_secs: u64,
}

impl RetryPolicy {
    /// Backoff delay before the given retry (`attempt` is 1-based: the
    /// delay after the 1st failed attempt is `attempt == 1`).
    fn delay_secs(&self, attempt: u32) -> u64 {
        let raw = self
            .initial_delay_secs
            .saturating_mul(2u64.saturating_pow(attempt - 1));
        std::cmp::min(raw, self.max_delay_secs)
    }
}

impl Default for RetryPolicy {
    /// 8 attempts, 5s initial backoff, 120s cap.
    ///
    /// Backoff schedule (7 retries): 5, 10, 20, 40, 80, 120, 120 — 395s
    /// of cumulative sleep. S3 `OperationAborted` (CreateBucket /
    /// DeleteBucket name races, clearing in ~60–90s) and `RequestTimeout`
    /// recurring under load both need a budget well past the 75s of
    /// sleep that the previous 5-attempt default gave (4 retries:
    /// 5+10+20+40); 8 attempts cover them without pinning a single
    /// operation for the ~10min an even larger budget would.
    fn default() -> Self {
        Self {
            max_attempts: 8,
            initial_delay_secs: 5,
            max_delay_secs: 120,
        }
    }
}

/// Capability required to send the builder inside a [`TokenOperation`].
///
/// The private field keeps construction inside this module, so provider call
/// sites must use [`retry_aws_operation_with_token`] or
/// [`send_aws_operation_with_token`].
pub(crate) struct TokenSendPermit(());

impl TokenSendPermit {
    fn new() -> Self {
        Self(())
    }
}

/// Retry a generated non-token AWS builder with exponential backoff.
///
/// A rebuilt request is sent only when both the failure classification and
/// the generated operation policy prove that resending cannot duplicate an
/// applied effect. The builder type supplies the operation name and policy;
/// callers cannot pass a token-bearing operation to this entry point.
///
/// - `policy`: The [`RetryPolicy`] budget — production callers pass
///   [`RetryPolicy::default()`].
/// - `builder`: A factory that rebuilds the SDK fluent builder per attempt.
pub(crate) async fn retry_aws_operation<F, B>(
    diagnostics: &carina_plugin_sdk::ProviderDiagnostics,
    policy: RetryPolicy,
    builder: F,
) -> Result<B::Output, SendFailure<B::Error>>
where
    F: Fn() -> B,
    B: AwsOperation<Resend = NoToken> + DecidedSend<()>,
    B::Error: ProvideErrorKind + ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
{
    retry_aws_builder(diagnostics, policy, builder, || ()).await
}

/// Retry a generated token-bearing AWS builder with one invocation token.
///
/// The wrapper applies `token` after every rebuild, so provider-level resends
/// cannot accidentally ask the SDK to synthesize a different token.
pub(crate) async fn retry_aws_operation_with_token<'a, F, B, C>(
    diagnostics: &carina_plugin_sdk::ProviderDiagnostics,
    token: &'a ClientToken,
    policy: RetryPolicy,
    builder: F,
) -> Result<B::Output, SendFailure<B::Error>>
where
    F: Fn() -> TokenOperation<B, C>,
    B: AwsOperation<Resend = WithToken> + TokenBearing,
    TokenOperation<B, C>: DecidedSend<(&'a ClientToken, TokenSendPermit)>
        + AwsOperation<Output = B::Output, Error = B::Error>,
    B::Error: ProvideErrorKind + ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
{
    retry_aws_builder(diagnostics, policy, builder, || {
        (token, TokenSendPermit::new())
    })
    .await
}

/// Send a generated token-bearing AWS builder exactly once.
///
/// Keeping even one-shot sends behind this entry point makes applying the
/// invocation token a type-checked invariant instead of call-site convention.
pub(crate) async fn send_aws_operation_with_token<'a, B, C>(
    token: &'a ClientToken,
    builder: TokenOperation<B, C>,
) -> Result<B::Output, SendFailure<B::Error>>
where
    B: AwsOperation<Resend = WithToken> + TokenBearing,
    TokenOperation<B, C>: DecidedSend<(&'a ClientToken, TokenSendPermit)>
        + AwsOperation<Output = B::Output, Error = B::Error>,
    B::Error: ProvideErrorKind + ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
{
    DecidedSend::send(builder, (token, TokenSendPermit::new()))
        .await
        .map_err(|error| {
            let classification = SendClassification::of(&error);
            SendFailure::new(classification, error)
        })
}

async fn retry_aws_builder<F, C, B, Context>(
    diagnostics: &carina_plugin_sdk::ProviderDiagnostics,
    policy: RetryPolicy,
    builder: F,
    context: C,
) -> Result<B::Output, SendFailure<B::Error>>
where
    F: Fn() -> B,
    C: Fn() -> Context,
    B: DecidedSend<Context>,
    B::Error: ProvideErrorKind + ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
{
    let mut attempt = 0;
    let mut maybe_sent = false;
    loop {
        attempt += 1;
        match DecidedSend::send(builder(), context()).await {
            Ok(result) => return Ok(result),
            Err(error) => {
                let classification = SendClassification::of(&error);
                match classification {
                    SendClassification::MaybeSent { .. } => maybe_sent = true,
                    SendClassification::NotSent(_) | SendClassification::Rejected => {}
                }
                if attempt < policy.max_attempts
                    && provider_retry_allowed(classification, B::IDEMPOTENCY, &error)
                {
                    let delay = policy.delay_secs(attempt);
                    let diagnostic = carina_core::provider_text::ProviderDiagnostic::new(error);
                    diagnostics.emit(carina_plugin_sdk::ProviderEvent::diagnostic(
                        carina_plugin_sdk::EventLevel::Warn,
                        carina_core::provider_text::ProviderText::new(format!(
                            "Retrying {} (attempt {}/{})",
                            B::NAME,
                            attempt,
                            policy.max_attempts
                        ))
                        .into(),
                        &diagnostic,
                    ));
                    sleep(Duration::from_secs(delay)).await;
                    continue;
                }
                let classification = if maybe_sent {
                    classification.with_prior_maybe_sent()
                } else {
                    classification
                };
                return Err(SendFailure::new(classification, error));
            }
        }
    }
}

/// S3 service-error codes that the AWS docs classify as transient but
/// the generated SDK does not flag as retryable.
///
/// The S3 Smithy model attaches no `@retryable` trait to any operation
/// error, so every S3 operation's generated `retryable_error_kind()`
/// returns `None` unconditionally (e.g. `DeleteBucketWebsiteError` only
/// has an `Unhandled` variant). Without this carve-out, transient S3
/// failures abort on the first occurrence instead of backing off.
///
/// - `RequestTimeout` (HTTP 400): "Your socket connection to the server
///   was not read from or written to within the timeout period." The
///   raw response is marked `retryable: true`; a retry of an idempotent
///   operation is safe.
/// - `SlowDown` (HTTP 503): S3 request-rate throttling — back off.
/// - `OperationAborted` (HTTP 409): CreateBucket / DeleteBucket race;
///   the bucket name's control-plane state clears in ~60–90s.
const S3_RETRYABLE_ERROR_CODES: &[&str] = &["RequestTimeout", "SlowDown", "OperationAborted"];

/// Decide whether a provider-level resend is both safe and worth retrying.
/// Safety uses all attempts; transience uses only the final attempt.
pub(crate) fn provider_retry_allowed<E, R>(
    classification: SendClassification,
    idempotency: Idempotency,
    err: &SdkError<E, R>,
) -> bool
where
    E: ProvideErrorKind + ProvideErrorMetadata,
{
    if !classification.resend_is_safe(idempotency) {
        return false;
    }

    match classification {
        SendClassification::NotSent(Transience::Transient)
        | SendClassification::MaybeSent {
            final_attempt: FinalAttempt::NotSent(Transience::Transient),
        } => return true,
        SendClassification::NotSent(Transience::Permanent)
        | SendClassification::MaybeSent {
            final_attempt: FinalAttempt::NotSent(Transience::Permanent),
        } => return false,
        SendClassification::Rejected
        | SendClassification::MaybeSent {
            final_attempt: FinalAttempt::Sent,
        } => {}
    }

    match err {
        SdkError::ConstructionFailure(_) => false,
        SdkError::TimeoutError(_) | SdkError::DispatchFailure(_) | SdkError::ResponseError(_) => {
            true
        }
        SdkError::ServiceError(ctx) => {
            let inner = ctx.err();
            if inner.retryable_error_kind().is_some() {
                return true;
            }
            // S3 carve-out: the SDK model flags no S3 error as
            // retryable, so consult the documented transient codes.
            // Disambiguate `code()` — both `ProvideErrorKind` and
            // `ProvideErrorMetadata` define a same-named accessor.
            matches!(
                ProvideErrorMetadata::code(inner),
                Some(code) if S3_RETRYABLE_ERROR_CODES.contains(&code)
            )
        }
        // `SdkError` is `#[non_exhaustive]`; future-added variants get
        // the conservative default (don't retry).
        _ => false,
    }
}

/// A patched update view that materializes historical values only when read.
///
/// Patch values are already live. Untouched snapshots, including hashes of
/// create-only secrets, stay historical unless the update consumes them.
#[derive(Debug)]
pub struct UpdateResource {
    pub(crate) id: ResourceId,
    attributes: HashMap<String, AttributeChange<UpdateAttribute>>,
}

/// An update keeps explicit removal distinct from an untouched, absent value.
/// Decoders may transform values, but cannot erase the removal variant.
/// `Unchanged` carries the prior-state snapshot value; `Unchanged(None)` means
/// the attribute is absent from both the prior state and the patch.
#[derive(Debug, Clone)]
pub(crate) enum AttributeChange<T> {
    Set(T),
    Removed,
    Unchanged(T),
}

impl<T> AttributeChange<T> {
    /// Return the set or prior-state value, applying the caller's removal
    /// policy only for `Removed`.
    pub(crate) fn resolve(
        self,
        on_removed: impl FnOnce() -> ProviderResult<T>,
    ) -> ProviderResult<T> {
        match self {
            Self::Set(value) | Self::Unchanged(value) => Ok(value),
            Self::Removed => on_removed(),
        }
    }

    pub(crate) fn try_map<U>(
        self,
        decode: impl FnOnce(T) -> ProviderResult<U>,
    ) -> ProviderResult<AttributeChange<U>> {
        match self {
            Self::Set(value) => decode(value).map(AttributeChange::Set),
            Self::Removed => Ok(AttributeChange::Removed),
            Self::Unchanged(value) => decode(value).map(AttributeChange::Unchanged),
        }
    }
}

/// Removal rejected at update time until core can reject it during planning.
#[derive(Debug, thiserror::Error)]
#[error(
    "removing `{attribute}` is not supported: {reason}; set it explicitly to the value you want, or replace the resource"
)]
pub(crate) struct AttributeRemovalError {
    pub(crate) attribute: String,
    pub(crate) reason: &'static str,
}

pub(crate) fn removal_error(
    id: &ResourceId,
    attribute: &str,
    reason: &'static str,
) -> ProviderError {
    ProviderError::invalid_input_caused_by(
        "Update rejected",
        AttributeRemovalError {
            attribute: attribute.into(),
            reason,
        },
    )
    .for_resource(id.clone())
}

#[derive(Debug)]
struct UpdateAttribute {
    snapshot: SnapshotValue,
    live: OnceLock<Value>,
}

impl UpdateAttribute {
    fn live(value: Value) -> Self {
        Self {
            snapshot: value.to_snapshot(),
            live: OnceLock::from(value),
        }
    }
}

impl UpdateResource {
    pub fn new(from: &SnapshotState, patch: &UpdatePatch) -> Self {
        let mut attributes: HashMap<_, _> = from
            .attributes
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    AttributeChange::Unchanged(UpdateAttribute {
                        snapshot: value.clone(),
                        live: OnceLock::new(),
                    }),
                )
            })
            .collect();
        for op in &patch.ops {
            match op {
                PatchOp::Add { key, value }
                | PatchOp::Replace { key, value }
                | PatchOp::Reassert { key, value } => {
                    attributes.insert(
                        key.clone(),
                        AttributeChange::Set(UpdateAttribute::live(value.clone())),
                    );
                }
                PatchOp::Remove { key } => {
                    attributes.insert(key.clone(), AttributeChange::Removed);
                }
            }
        }
        Self {
            id: from.id.clone(),
            attributes,
        }
    }

    pub(crate) fn attribute_change(
        &self,
        name: &str,
    ) -> ProviderResult<AttributeChange<Option<&Value>>> {
        match self.attributes.get(name) {
            Some(AttributeChange::Set(attribute)) => self
                .decode_attribute(name, attribute)
                .map(|value| AttributeChange::Set(Some(value))),
            Some(AttributeChange::Removed) => Ok(AttributeChange::Removed),
            Some(AttributeChange::Unchanged(attribute)) => self
                .decode_attribute(name, attribute)
                .map(|value| AttributeChange::Unchanged(Some(value))),
            None => Ok(AttributeChange::Unchanged(None)),
        }
    }

    fn decode_attribute<'a>(
        &self,
        name: &str,
        attribute: &'a UpdateAttribute,
    ) -> ProviderResult<&'a Value> {
        if let Some(value) = attribute.live.get() {
            return Ok(value);
        }
        let value = attribute
            .snapshot
            .to_value_at(format!("{}.{}", self.id, name))
            .map_err(|error| {
                ProviderError::invalid_input_caused_by(
                    "update attribute contains an unavailable historical value",
                    error,
                )
                .for_resource(self.id.clone())
            })?;
        Ok(attribute.live.get_or_init(|| value))
    }

    /// Values provided by the patch or explicitly consumed by the update.
    pub(crate) fn materialized_attributes(&self) -> HashMap<String, Value> {
        self.attributes
            .iter()
            .filter_map(|(key, change)| match change {
                AttributeChange::Set(attribute) | AttributeChange::Unchanged(attribute) => {
                    attribute
                        .live
                        .get()
                        .map(|value| (key.clone(), value.clone()))
                }
                AttributeChange::Removed => None,
            })
            .collect()
    }

    /// Preserve historical inputs without making them live. Outputs belong to read-back.
    pub(crate) fn snapshot_input_attributes(
        &self,
        schema: &CompiledResourceSchema,
    ) -> HashMap<String, SnapshotValue> {
        self.attributes
            .iter()
            .filter(|(key, _)| {
                schema
                    .attributes()
                    .get(*key)
                    .is_some_and(|attribute| !attribute.is_read_only())
            })
            .filter_map(|(key, change)| match change {
                AttributeChange::Set(attribute) | AttributeChange::Unchanged(attribute) => {
                    Some((key.clone(), attribute.snapshot.clone()))
                }
                AttributeChange::Removed => None,
            })
            .collect()
    }

    /// Build a resulting-value view only after the consumer explicitly chooses
    /// what removed inputs mean. Send decoders preserve `attribute_change`.
    pub(crate) fn materialize(
        &self,
        names: &[&str],
        on_removed: impl Fn(&str) -> ProviderResult<Option<Value>>,
    ) -> ProviderResult<Resource> {
        let mut resource = Resource::from_id(self.id.clone());
        for name in names {
            let value = self
                .attribute_change(name)?
                .try_map(|value| Ok(value.cloned()))?
                .resolve(|| on_removed(name))?;
            if let Some(value) = value {
                resource.set_attr(*name, value);
            }
        }
        Ok(resource)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    // These pre-existing assertions inspect resulting values. Declare removal
    // as absence in this test-only projection; production UpdateResource has
    // no Option accessor and cannot implement SendResource.
    trait ResultingTestValue {
        fn get_attr(&self, name: &str) -> ProviderResult<Option<&Value>>;
    }

    impl ResultingTestValue for UpdateResource {
        fn get_attr(&self, name: &str) -> ProviderResult<Option<&Value>> {
            self.attribute_change(name)?.resolve(|| Ok(None))
        }
    }

    fn make_test_resource(attrs: Vec<(&str, &str)>) -> Resource {
        let mut resource = Resource::new("acm.Certificate", "test");
        for (k, v) in attrs {
            resource.attributes.insert(
                k.to_string(),
                Value::Concrete(ConcreteValue::String(v.to_string().into())),
            );
        }
        resource
    }

    fn make_resource_with_value(attr_name: &str, value: Value) -> Resource {
        let mut resource = Resource::new("acm.Certificate", "test");
        resource.attributes.insert(attr_name.to_string(), value);
        resource
    }

    fn make_resource_with_struct_field(field_name: &str, value: Value) -> Resource {
        make_resource_with_value(
            "options",
            Value::Concrete(ConcreteValue::Map(
                [(field_name.to_string(), value)].into_iter().collect(),
            )),
        )
    }

    fn acm_schema() -> &'static CompiledResourceSchema {
        crate::test_resource_schema("acm.Certificate")
    }

    fn canonical_validation_method_value() -> Value {
        use carina_core::schema::{AttributeType, enum_identity};

        let attr_type = AttributeType::enum_(
            enum_identity("ValidationMethod", Some("aws.acm.Certificate")),
            Some(vec!["DNS".to_string(), "EMAIL".to_string()]),
            vec![
                ("DNS".to_string(), "dns".to_string()),
                ("EMAIL".to_string(), "email".to_string()),
            ],
            None,
            None,
        );
        let schema = crate::test_rootless_type(attr_type);
        schema
            .canonicalize_state(Value::Concrete(ConcreteValue::String("DNS".into())))
            .into_present()
            .expect("validation-method fixture must remain present")
    }

    fn canonical_certificate_transparency_value() -> Value {
        use carina_core::schema::{AttributeType, enum_identity};

        let attr_type = AttributeType::enum_(
            enum_identity(
                "CertificateTransparencyLoggingPreference",
                Some("aws.acm.Certificate.CertificateOptions"),
            ),
            Some(vec!["DISABLED".to_string(), "ENABLED".to_string()]),
            vec![
                ("DISABLED".to_string(), "disabled".to_string()),
                ("ENABLED".to_string(), "enabled".to_string()),
            ],
            None,
            None,
        );
        let schema = crate::test_rootless_type(attr_type);
        schema
            .canonicalize_state(Value::Concrete(ConcreteValue::String("ENABLED".into())))
            .into_present()
            .expect("certificate-transparency fixture must remain present")
    }

    #[test]
    fn update_patch_materializes_only_accessed_historical_values() {
        use carina_core::resource::DeferredValue;
        use std::collections::HashMap;

        let id = ResourceId::with_provider_identity("aws", "ec2.Vpc", "secret", None);
        let cidr = Value::Concrete(ConcreteValue::String("10.0.0.0/16".into()));
        let mut from = crate::read_model::test_existing_state(
            id,
            HashMap::from([("cidr_block".into(), cidr.clone())]),
        )
        .to_snapshot();
        from.attributes.insert(
            "token".into(),
            carina_core::value::redact_secrets_in_value(&Value::Deferred(DeferredValue::Secret(
                carina_core::resource::SecretPayload::from_observation(Value::Concrete(
                    ConcreteValue::String("old-secret".into()),
                )),
            )))
            .expect("secret fixture should redact"),
        );
        let resource = UpdateResource::new(&from, &UpdatePatch { ops: vec![] });
        assert!(resource.materialized_attributes().is_empty());
        let error = resource
            .get_attr("token")
            .expect_err("a consumed historical secret requires plaintext");
        assert!(matches!(&error, ProviderError::InvalidInput(_)));
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert!(error.to_string().contains("token"), "{error}");
        let cause = error
            .detail()
            .cause()
            .and_then(|cause| cause.downcast_ref::<carina_core::resource::UnavailableSecretError>())
            .expect("the unavailable snapshot error must remain typed");
        assert!(
            cause.matches_for_test::<carina_core::resource::UnavailableSecretError>(|error| error
                .path()
                == "aws.ec2.Vpc.secret.token")
        );
        assert!(resource.materialized_attributes().is_empty());
        carina_core::assert_differ_eq!(resource.get_attr("cidr_block").unwrap(), Some(&cidr));
        assert_eq!(resource.materialized_attributes().len(), 1);

        let replacement = Value::Concrete(ConcreteValue::String("new-secret".into()));
        for op in [
            PatchOp::Add {
                key: "token".into(),
                value: replacement.clone(),
            },
            PatchOp::Replace {
                key: "token".into(),
                value: replacement.clone(),
            },
            PatchOp::Reassert {
                key: "token".into(),
                value: replacement.clone(),
            },
        ] {
            let resource = UpdateResource::new(&from, &UpdatePatch { ops: vec![op] });
            assert_eq!(resource.materialized_attributes().len(), 1);
            carina_core::assert_differ_eq!(
                resource.materialized_attributes().get("token"),
                Some(&replacement)
            );
            carina_core::assert_differ_eq!(resource.get_attr("token").unwrap(), Some(&replacement));
        }
        let resource = UpdateResource::new(
            &from,
            &UpdatePatch {
                ops: vec![PatchOp::Remove {
                    key: "token".into(),
                }],
            },
        );
        assert!(resource.get_attr("token").unwrap().is_none());
    }

    #[test]
    fn update_resource_applies_add_replace_reassert_remove() {
        use carina_core::provider::{PatchOp, UpdatePatch};
        use std::collections::HashMap;

        // The patch adds one attribute, replaces one, reasserts one, and removes one.
        let id = ResourceId::with_provider_identity("aws", "ec2.Vpc", "test", None);
        let mut from_attrs: HashMap<String, Value> = HashMap::new();
        from_attrs.insert(
            "cidr_block".into(),
            Value::Concrete(ConcreteValue::String("10.0.0.0/16".into())),
        );
        from_attrs.insert(
            "tags".into(),
            Value::Concrete(ConcreteValue::Map(
                [(
                    "Name".to_string(),
                    Value::Concrete(ConcreteValue::String("old".into())),
                )]
                .into_iter()
                .collect(),
            )),
        );
        from_attrs.insert(
            "write_only_token".into(),
            Value::Concrete(ConcreteValue::String("saved-placeholder".into())),
        );
        let from = crate::read_model::test_existing_state(id, from_attrs);

        let patch = UpdatePatch {
            ops: vec![
                // Add a brand-new attribute
                PatchOp::Add {
                    key: "instance_tenancy".into(),
                    value: Value::Concrete(ConcreteValue::String("default".into())),
                },
                // Replace the existing tags
                PatchOp::Replace {
                    key: "tags".into(),
                    value: Value::Concrete(ConcreteValue::Map(
                        [(
                            "Name".to_string(),
                            Value::Concrete(ConcreteValue::String("new".into())),
                        )]
                        .into_iter()
                        .collect(),
                    )),
                },
                // Reassert a desired write-only value over its saved-state placeholder.
                PatchOp::Reassert {
                    key: "write_only_token".into(),
                    value: Value::Concrete(ConcreteValue::String("secret".into())),
                },
                // Remove cidr_block
                PatchOp::Remove {
                    key: "cidr_block".into(),
                },
            ],
        };

        let to = UpdateResource::new(&from.to_snapshot(), &patch);

        assert!(
            to.get_attr("cidr_block").unwrap().is_none(),
            "Remove op should drop the key"
        );
        carina_core::assert_differ_eq!(
            to.get_attr("instance_tenancy").unwrap(),
            Some(&Value::Concrete(ConcreteValue::String("default".into()))),
            "Add op should insert the new value"
        );
        carina_core::assert_differ_eq!(
            to.get_attr("write_only_token").unwrap(),
            Some(&Value::Concrete(ConcreteValue::String("secret".into()))),
            "Reassert op should insert the sent write-only value"
        );
        match to.get_attr("tags").unwrap() {
            Some(Value::Concrete(ConcreteValue::Map(m))) => {
                carina_core::assert_differ_eq!(
                    m.get("Name"),
                    Some(&Value::Concrete(ConcreteValue::String("new".into())))
                );
            }
            other => panic!("expected tags map, got {:?}", other),
        }
        // ResourceId is preserved from `from`
        assert_eq!(to.id.resource_type, "ec2.Vpc");
    }

    #[test]
    fn test_require_enum_attr_string() {
        let schema = acm_schema();
        let resource = make_test_resource(vec![("validation_method", "DNS")]);
        assert_eq!(
            require_enum_attr(&resource, schema, "validation_method").unwrap(),
            "DNS"
        );
    }

    #[test]
    fn test_require_enum_attr_canonical_enum() {
        let schema = acm_schema();
        let resource =
            make_resource_with_value("validation_method", canonical_validation_method_value());
        assert_eq!(
            require_enum_attr(&resource, schema, "validation_method").unwrap(),
            "DNS"
        );
    }

    #[test]
    fn test_require_enum_attr_missing_is_err() {
        let schema = acm_schema();
        let resource = make_test_resource(vec![]);
        assert!(require_enum_attr(&resource, schema, "validation_method").is_err());
    }

    #[test]
    fn test_require_enum_attr_non_enum_shape_is_err() {
        let schema = acm_schema();
        let resource =
            make_resource_with_value("validation_method", Value::Concrete(ConcreteValue::Int(1)));
        assert!(require_enum_attr(&resource, schema, "validation_method").is_err());
    }

    #[test]
    fn test_optional_enum_attr_string() {
        let schema = acm_schema();
        let resource = make_test_resource(vec![("validation_method", "DNS")]);
        assert_eq!(
            optional_enum_attr(&resource, schema, "validation_method").unwrap(),
            Some("DNS")
        );
    }

    #[test]
    fn test_optional_enum_attr_canonical_enum() {
        let schema = acm_schema();
        let resource =
            make_resource_with_value("validation_method", canonical_validation_method_value());
        assert_eq!(
            optional_enum_attr(&resource, schema, "validation_method").unwrap(),
            Some("DNS")
        );
    }

    #[test]
    fn test_optional_enum_attr_missing_is_none() {
        let schema = acm_schema();
        let resource = make_test_resource(vec![]);
        assert_eq!(
            optional_enum_attr(&resource, schema, "validation_method").unwrap(),
            None
        );
    }

    #[test]
    fn test_optional_enum_attr_invalid_closed_enum_is_err() {
        let schema = acm_schema();
        let resource = make_test_resource(vec![("validation_method", "dns")]);
        let error = optional_enum_attr(&resource, schema, "validation_method")
            .expect_err("an invalid closed-enum member must not become None");
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        let rendered = error.to_string();
        let reason = "does not exactly match a declared API value";

        assert!(
            rendered.contains(reason),
            "full provider error must retain the enum rejection reason: {rendered}"
        );
        assert_eq!(
            rendered.matches(reason).count(),
            1,
            "enum rejection reason must appear exactly once: {rendered}"
        );
        assert!(
            error.detail().cause().is_some(),
            "typed enum error must be retained"
        );
    }

    #[test]
    fn test_optional_enum_attr_non_enum_shape_is_err() {
        let schema = acm_schema();
        let resource = make_resource_with_value(
            "validation_method",
            Value::Concrete(ConcreteValue::Bool(true)),
        );
        assert!(optional_enum_attr(&resource, schema, "validation_method").is_err());
    }

    #[test]
    fn test_optional_bool_attr_bool() {
        let true_resource =
            make_resource_with_value("enabled", Value::Concrete(ConcreteValue::Bool(true)));
        let false_resource =
            make_resource_with_value("enabled", Value::Concrete(ConcreteValue::Bool(false)));
        assert_eq!(optional_bool_attr(&true_resource, "enabled"), Some(true));
        assert_eq!(optional_bool_attr(&false_resource, "enabled"), Some(false));
    }

    #[test]
    fn test_optional_bool_attr_missing_is_none() {
        let resource = make_test_resource(vec![]);
        assert_eq!(optional_bool_attr(&resource, "enabled"), None);
    }

    #[test]
    fn test_optional_bool_attr_wrong_shape_is_none() {
        let string_resource = make_resource_with_value(
            "enabled",
            Value::Concrete(ConcreteValue::String("true".into())),
        );
        let int_resource =
            make_resource_with_value("enabled", Value::Concrete(ConcreteValue::Int(1)));
        assert_eq!(optional_bool_attr(&string_resource, "enabled"), None);
        assert_eq!(optional_bool_attr(&int_resource, "enabled"), None);
    }

    #[test]
    fn test_optional_enum_struct_field_string() {
        let schema = acm_schema();
        let resource = make_resource_with_struct_field(
            "certificate_transparency_logging_preference",
            Value::Concrete(ConcreteValue::String("ENABLED".to_string().into())),
        );
        assert_eq!(
            optional_enum_struct_field(
                &resource,
                schema,
                "options",
                "certificate_transparency_logging_preference"
            )
            .unwrap(),
            Some("ENABLED")
        );
    }

    #[test]
    fn test_optional_enum_struct_field_canonical_enum() {
        let schema = acm_schema();
        let resource = make_resource_with_struct_field(
            "certificate_transparency_logging_preference",
            canonical_certificate_transparency_value(),
        );
        assert_eq!(
            optional_enum_struct_field(
                &resource,
                schema,
                "options",
                "certificate_transparency_logging_preference"
            )
            .unwrap(),
            Some("ENABLED")
        );
    }

    #[test]
    fn test_optional_int_struct_field_int() {
        let resource = make_resource_with_struct_field(
            "amazon_side_asn",
            Value::Concrete(ConcreteValue::Int(64512)),
        );
        assert_eq!(
            optional_int_struct_field(&resource, "options", "amazon_side_asn"),
            Some(64512)
        );
    }

    #[test]
    fn test_optional_bool_struct_field_bool() {
        let resource = make_resource_with_struct_field(
            "enable_resource_name_dns_a_record",
            Value::Concrete(ConcreteValue::Bool(true)),
        );
        assert_eq!(
            optional_bool_struct_field(&resource, "options", "enable_resource_name_dns_a_record"),
            Some(true)
        );
    }

    #[test]
    fn test_optional_string_struct_field_string() {
        let resource = make_resource_with_struct_field(
            "domain_name",
            Value::Concrete(ConcreteValue::String("example.com".to_string().into())),
        );
        assert_eq!(
            optional_string_struct_field(&resource, "options", "domain_name"),
            Some("example.com")
        );
    }

    #[test]
    fn test_optional_string_list_struct_field_string_list() {
        let resource = make_resource_with_struct_field(
            "transit_gateway_cidr_blocks",
            Value::Concrete(ConcreteValue::StringList(vec![
                "10.0.0.0/24".to_string().into(),
            ])),
        );
        assert_eq!(
            optional_string_list_struct_field(&resource, "options", "transit_gateway_cidr_blocks"),
            Some(vec!["10.0.0.0/24".to_string()])
        );
    }

    #[test]
    fn test_optional_string_list_struct_field_list_of_string() {
        let resource = make_resource_with_struct_field(
            "transit_gateway_cidr_blocks",
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::String("10.0.0.0/24".to_string().into()),
            )])),
        );
        assert_eq!(
            optional_string_list_struct_field(&resource, "options", "transit_gateway_cidr_blocks"),
            Some(vec!["10.0.0.0/24".to_string()])
        );
    }

    #[test]
    fn test_struct_field_helpers_missing_outer_struct_are_none() {
        let schema = acm_schema();
        let resource = make_test_resource(vec![]);
        assert_eq!(
            optional_enum_struct_field(
                &resource,
                schema,
                "options",
                "certificate_transparency_logging_preference",
            )
            .unwrap(),
            None
        );
        assert_eq!(
            optional_int_struct_field(&resource, "options", "amazon_side_asn"),
            None
        );
        assert_eq!(
            optional_bool_struct_field(&resource, "options", "enable_resource_name_dns_a_record"),
            None
        );
        assert_eq!(
            optional_string_struct_field(&resource, "options", "domain_name"),
            None
        );
        assert_eq!(
            optional_string_list_struct_field(&resource, "options", "transit_gateway_cidr_blocks"),
            None
        );
    }

    #[test]
    fn test_struct_field_helpers_non_map_outer_struct_are_none() {
        let schema = acm_schema();
        let resource = make_resource_with_value(
            "options",
            Value::Concrete(ConcreteValue::String("not-a-map".to_string().into())),
        );
        assert!(
            optional_enum_struct_field(
                &resource,
                schema,
                "options",
                "certificate_transparency_logging_preference",
            )
            .is_err()
        );
        assert_eq!(
            optional_int_struct_field(&resource, "options", "amazon_side_asn"),
            None
        );
        assert_eq!(
            optional_bool_struct_field(&resource, "options", "enable_resource_name_dns_a_record"),
            None
        );
        assert_eq!(
            optional_string_struct_field(&resource, "options", "domain_name"),
            None
        );
        assert_eq!(
            optional_string_list_struct_field(&resource, "options", "transit_gateway_cidr_blocks"),
            None
        );
    }

    #[test]
    fn test_struct_field_helpers_missing_field_are_none() {
        let schema = acm_schema();
        let resource = make_resource_with_value(
            "options",
            Value::Concrete(ConcreteValue::Map(IndexMap::new())),
        );
        assert_eq!(
            optional_enum_struct_field(
                &resource,
                schema,
                "options",
                "certificate_transparency_logging_preference",
            )
            .unwrap(),
            None
        );
        assert_eq!(
            optional_int_struct_field(&resource, "options", "amazon_side_asn"),
            None
        );
        assert_eq!(
            optional_bool_struct_field(&resource, "options", "enable_resource_name_dns_a_record"),
            None
        );
        assert_eq!(
            optional_string_struct_field(&resource, "options", "domain_name"),
            None
        );
        assert_eq!(
            optional_string_list_struct_field(&resource, "options", "transit_gateway_cidr_blocks"),
            None
        );
    }

    #[test]
    fn test_struct_field_helpers_wrong_shape_errors_for_enum_and_is_none_for_others() {
        let schema = acm_schema();
        let enum_resource = make_resource_with_struct_field(
            "certificate_transparency_logging_preference",
            Value::Concrete(ConcreteValue::Bool(true)),
        );
        let int_resource = make_resource_with_struct_field(
            "amazon_side_asn",
            Value::Concrete(ConcreteValue::String("64512".to_string().into())),
        );
        let list_resource = make_resource_with_struct_field(
            "transit_gateway_cidr_blocks",
            Value::Concrete(ConcreteValue::Int(1)),
        );
        let bool_resource = make_resource_with_struct_field(
            "enable_resource_name_dns_a_record",
            Value::Concrete(ConcreteValue::String("true".to_string().into())),
        );
        let string_resource =
            make_resource_with_struct_field("domain_name", Value::Concrete(ConcreteValue::Int(1)));
        let string_enum_identifier_resource = make_resource_with_struct_field(
            "domain_name",
            Value::Concrete(ConcreteValue::enum_identifier("example")),
        );
        let mixed_list_resource = make_resource_with_struct_field(
            "transit_gateway_cidr_blocks",
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Int(1),
            )])),
        );
        assert!(
            optional_enum_struct_field(
                &enum_resource,
                schema,
                "options",
                "certificate_transparency_logging_preference",
            )
            .is_err()
        );
        assert_eq!(
            optional_int_struct_field(&int_resource, "options", "amazon_side_asn"),
            None
        );
        assert_eq!(
            optional_bool_struct_field(
                &bool_resource,
                "options",
                "enable_resource_name_dns_a_record"
            ),
            None
        );
        assert_eq!(
            optional_string_struct_field(&string_resource, "options", "domain_name"),
            None
        );
        assert_eq!(
            optional_string_struct_field(
                &string_enum_identifier_resource,
                "options",
                "domain_name"
            ),
            None
        );
        assert_eq!(
            optional_string_list_struct_field(
                &list_resource,
                "options",
                "transit_gateway_cidr_blocks"
            ),
            None
        );
        assert_eq!(
            optional_string_list_struct_field(
                &mixed_list_resource,
                "options",
                "transit_gateway_cidr_blocks"
            ),
            None
        );
    }

    #[test]
    fn sdk_builder_error_retains_source_chain() {
        use aws_smithy_types::error::operation::BuildError;
        use carina_core::provider_text::ProviderDiagnostic;

        let builder = BuildError::other(std::io::Error::other("builder source witness"));
        let error = ProviderError::api_error_caused_by("Failed to build tag", builder);
        let diagnostic = ProviderDiagnostic::new(error.clone());
        assert!(diagnostic.source_is::<BuildError>());
        assert!(diagnostic.source_is::<std::io::Error>());
        let host =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert_eq!(host.detail().context(), "Failed to build tag");
        assert!(host.to_string().contains("builder source witness"));
    }

    #[test]
    fn caused_by_renders_full_chain() {
        // Simulate a chained error: outer wraps inner
        #[derive(Debug)]
        struct InnerError;
        impl std::fmt::Display for InnerError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "InvalidChangeBatch: record already exists")
            }
        }
        impl std::error::Error for InnerError {}

        #[derive(Debug)]
        struct OuterError(InnerError);
        impl std::fmt::Display for OuterError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "service error")
            }
        }
        impl std::error::Error for OuterError {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let err = OuterError(InnerError);

        let error = ProviderError::api_error_caused_by("ChangeResourceRecordSets failed", err);
        let good =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
                .to_string();
        assert!(
            good.contains("InvalidChangeBatch"),
            "expected full chain, got: {}",
            good
        );
    }

    #[test]
    fn caused_by_renders_single_error() {
        #[derive(Debug)]
        struct SimpleError;
        impl std::fmt::Display for SimpleError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "something went wrong")
            }
        }
        impl std::error::Error for SimpleError {}

        let error = ProviderError::api_error_caused_by("CreateBucket failed", SimpleError);
        let msg =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
                .to_string();
        assert!(
            msg.starts_with("CreateBucket failed: something went wrong"),
            "expected context + message, got: {}",
            msg
        );
    }

    #[test]
    fn create_discovery_tag_specification_is_always_stamped() {
        let resource = Resource::with_provider("aws", "ec2.Vpc", "example", None).with_attribute(
            "tags",
            Value::Concrete(ConcreteValue::Map(IndexMap::from([
                (
                    crate::aws_operation::EC2_CREATE_TOKEN_TAG.to_string(),
                    Value::Concrete(ConcreteValue::String("user-value".into())),
                ),
                (
                    "Name".to_string(),
                    Value::Concrete(ConcreteValue::String("example".into())),
                ),
            ]))),
        );
        let token = ClientToken::new();

        let tag_spec = build_tag_specification_with_create_token(
            resource.get_attr("tags"),
            ResourceType::Vpc,
            &token,
        );

        assert_eq!(tag_spec.resource_type(), Some(&ResourceType::Vpc));
        let discovery_tags = tag_spec
            .tags()
            .iter()
            .filter(|tag| tag.key() == Some(crate::aws_operation::EC2_CREATE_TOKEN_TAG))
            .collect::<Vec<_>>();
        assert_eq!(discovery_tags.len(), 1);
        assert_eq!(discovery_tags[0].value(), Some(token.as_str()));
        assert!(
            tag_spec
                .tags()
                .iter()
                .any(|tag| tag.key() == Some("Name") && tag.value() == Some("example"))
        );
    }

    // Mock service-error type for testing the retry classifier. Implements
    // the minimum traits the helper requires: `ProvideErrorKind` (for
    // SDK-modeled retryability) and `ProvideErrorMetadata` (for the S3
    // `OperationAborted` carve-out).
    use aws_smithy_runtime_api::client::orchestrator::HttpResponse;
    use aws_smithy_runtime_api::client::result::{ConnectorError, SdkError};
    use aws_smithy_types::body::SdkBody;
    use aws_smithy_types::error::ErrorMetadata;
    use aws_smithy_types::error::metadata::ProvideErrorMetadata;
    use aws_smithy_types::retry::{ErrorKind, ProvideErrorKind};
    use carina_aws_types::attach_single_attempt_verdict_for_test;

    use crate::aws_operation::{
        AwsOperation, ClientToken, DecidedSend, NoToken, TokenBearing, TokenOperation, WithToken,
    };

    #[derive(Debug)]
    struct MockServiceError {
        meta: ErrorMetadata,
        retryable: Option<ErrorKind>,
    }

    impl MockServiceError {
        fn new(code: impl Into<String>, retryable: Option<ErrorKind>) -> Self {
            let meta = ErrorMetadata::builder().code(code).build();
            Self { meta, retryable }
        }
    }

    impl std::fmt::Display for MockServiceError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{:?}", self.meta)
        }
    }

    impl std::error::Error for MockServiceError {}

    impl ProvideErrorMetadata for MockServiceError {
        fn meta(&self) -> &ErrorMetadata {
            &self.meta
        }
    }

    impl ProvideErrorKind for MockServiceError {
        fn retryable_error_kind(&self) -> Option<ErrorKind> {
            self.retryable
        }
        fn code(&self) -> Option<&str> {
            self.meta.code()
        }
    }

    fn http_response(status: u16) -> HttpResponse {
        HttpResponse::new(status.try_into().unwrap(), SdkBody::empty())
    }

    fn service_err(
        code: &str,
        retryable: Option<ErrorKind>,
    ) -> SdkError<MockServiceError, HttpResponse> {
        let status = match code {
            "OperationAborted" => 409,
            "RequestTimeout" | "ValidationException" => 400,
            "SlowDown" | "InternalError" => 503,
            "Throttling" | "RequestLimitExceeded" => 429,
            _ => 500,
        };
        let classification = match (code, retryable, status) {
            (_, Some(ErrorKind::ThrottlingError), _)
            | ("Throttling" | "RequestLimitExceeded" | "SlowDown" | "OperationAborted", _, _) => {
                SendClassification::Rejected
            }
            ("RequestTimeout" | "InternalError", _, _) => SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent,
            },
            (_, _, 400..=499) => SendClassification::Rejected,
            _ => SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent,
            },
        };
        let mut response = http_response(status);
        attach_single_attempt_verdict_for_test(&mut response, classification);
        SdkError::service_error(MockServiceError::new(code, retryable), response)
    }

    fn other_dispatch_err() -> SdkError<MockServiceError, HttpResponse> {
        SdkError::dispatch_failure(ConnectorError::other(
            std::io::Error::other("unclassified local failure").into(),
            None,
        ))
    }

    #[derive(Debug, Clone, Copy)]
    enum MockFailure {
        Construction,
        Timeout,
        Response,
        Service {
            code: &'static str,
            retryable: Option<ErrorKind>,
        },
    }

    #[derive(Clone)]
    struct MockCall {
        attempts: std::sync::Arc<std::sync::atomic::AtomicU32>,
        failures: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<MockFailure>>>,
    }

    impl MockCall {
        fn new(failure: MockFailure) -> Self {
            Self::scripted([failure])
        }

        fn scripted(failures: impl IntoIterator<Item = MockFailure>) -> Self {
            Self {
                attempts: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
                failures: std::sync::Arc::new(std::sync::Mutex::new(
                    failures.into_iter().collect(),
                )),
            }
        }

        fn attempts(&self) -> u32 {
            self.attempts.load(std::sync::atomic::Ordering::SeqCst)
        }

        #[allow(clippy::result_large_err)]
        fn execute(&self) -> Result<&'static str, SdkError<MockServiceError, HttpResponse>> {
            self.attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let failure = self
                .failures
                .lock()
                .expect("failure script lock")
                .pop_front();
            let Some(failure) = failure else {
                return Ok("success");
            };
            match failure {
                MockFailure::Construction => Err(SdkError::construction_failure(
                    "request serialization failed",
                )),
                MockFailure::Timeout => Err(SdkError::timeout_error("hit deadline")),
                MockFailure::Response => {
                    let mut response = http_response(400);
                    attach_single_attempt_verdict_for_test(
                        &mut response,
                        SendClassification::Rejected,
                    );
                    Err(SdkError::response_error(
                        "response body could not be deserialized",
                        response,
                    ))
                }
                MockFailure::Service { code, retryable } => Err(service_err(code, retryable)),
            }
        }
    }

    macro_rules! mock_no_token_operation {
        ($builder:ident, $name:literal, $idempotency:expr) => {
            #[derive(Clone)]
            struct $builder(MockCall);

            impl AwsOperation for $builder {
                type Resend = NoToken;
                type Output = &'static str;
                type Error = MockServiceError;

                const NAME: &'static str = $name;
                const IDEMPOTENCY: carina_aws_types::Idempotency = $idempotency;
            }

            impl DecidedSend<()> for $builder {
                fn send(
                    self,
                    (): (),
                ) -> impl std::future::Future<
                    Output = Result<Self::Output, SdkError<Self::Error, HttpResponse>>,
                > + Send {
                    std::future::ready(self.0.execute())
                }
            }
        };
    }

    mock_no_token_operation!(
        MockCreateVpc,
        "ec2.CreateVpc",
        carina_aws_types::Idempotency::NotIdempotent
    );
    mock_no_token_operation!(
        MockDescribeVpcs,
        "ec2.DescribeVpcs",
        carina_aws_types::Idempotency::ReadOnly
    );
    mock_no_token_operation!(
        MockCreateBucket,
        "s3.CreateBucket",
        carina_aws_types::Idempotency::NotIdempotent
    );

    #[derive(Clone)]
    struct MockCreateNatGateway {
        call: MockCall,
        token: Option<String>,
        seen_tokens: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl AwsOperation for MockCreateNatGateway {
        type Resend = WithToken;
        type Output = &'static str;
        type Error = MockServiceError;

        const NAME: &'static str = "ec2.CreateNatGateway";
        const IDEMPOTENCY: carina_aws_types::Idempotency =
            carina_aws_types::Idempotency::IdempotencyToken;
    }

    impl MockCreateNatGateway {
        // The error is the SDK's SdkError passed through unchanged.
        #[allow(clippy::result_large_err)]
        fn send(
            self,
        ) -> impl std::future::Future<
            Output = Result<
                <Self as AwsOperation>::Output,
                SdkError<<Self as AwsOperation>::Error, HttpResponse>,
            >,
        > + Send {
            std::future::ready({
                self.seen_tokens
                    .lock()
                    .expect("token lock")
                    .push(self.token.expect("wrapper must apply the token"));
                self.call.execute()
            })
        }
    }

    impl TokenBearing for MockCreateNatGateway {
        fn with_client_token(mut self, token: &ClientToken) -> Self {
            self.token = Some(token.as_str().to_string());
            self
        }
    }

    impl<'a> DecidedSend<(&'a ClientToken, TokenSendPermit)>
        for TokenOperation<MockCreateNatGateway, ()>
    {
        fn send(
            self,
            (token, permit): (&'a ClientToken, TokenSendPermit),
        ) -> impl std::future::Future<
            Output = Result<Self::Output, SdkError<Self::Error, HttpResponse>>,
        > + Send {
            self.send_with_token_using(token, permit, |builder, ()| builder.send())
        }
    }

    #[test]
    fn sdk_marked_transient_error_retries() {
        // Service returned a response the SDK flagged as transient
        // (e.g. RequestTimeout — the bug behind #260). Should retry.
        let err = service_err("RequestTimeout", Some(ErrorKind::TransientError));
        assert!(provider_retry_allowed(
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent
            },
            Idempotency::ReadOnly,
            &err
        ));
    }

    #[test]
    fn sdk_marked_throttling_retries() {
        let err = service_err("Throttling", Some(ErrorKind::ThrottlingError));
        assert!(provider_retry_allowed(
            SendClassification::Rejected,
            Idempotency::NotIdempotent,
            &err
        ));
    }

    #[test]
    fn sdk_marked_server_error_retries() {
        let err = service_err("InternalError", Some(ErrorKind::ServerError));
        assert!(provider_retry_allowed(
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent
            },
            Idempotency::ReadOnly,
            &err
        ));
    }

    #[test]
    fn unmodeled_client_error_does_not_retry() {
        // Validation / permission / not-found errors must terminate
        // immediately — they will never succeed on a second attempt.
        let err = service_err("ValidationException", None);
        assert!(!provider_retry_allowed(
            SendClassification::Rejected,
            Idempotency::NotIdempotent,
            &err
        ));
    }

    #[test]
    fn s3_operation_aborted_retries_despite_no_sdk_flag() {
        // S3 CreateBucket / DeleteBucket race: the SDK does not classify
        // OperationAborted (HTTP 409) as retryable, but the AWS docs say
        // to back off because the control plane clears in ~60–90s.
        // See carina-rs/carina-provider-aws#156.
        let err = service_err("OperationAborted", None);
        assert!(provider_retry_allowed(
            SendClassification::Rejected,
            Idempotency::NotIdempotent,
            &err
        ));
    }

    #[test]
    fn s3_request_timeout_retries_despite_no_sdk_flag() {
        // Reproduces carina-rs/carina-provider-aws#272: the real S3 SDK
        // attaches NO `@retryable` trait to any operation error, so the
        // generated `retryable_error_kind()` returns `None` even for
        // RequestTimeout. The fixture passes `None` to match that real
        // behavior (earlier tests passed `Some(..)`, which the actual
        // SDK never produces). The documented-codes carve-out must still
        // classify RequestTimeout as retryable.
        let err = service_err("RequestTimeout", None);
        assert!(provider_retry_allowed(
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent
            },
            Idempotency::ReadOnly,
            &err
        ));
    }

    #[test]
    fn s3_slow_down_retries_despite_no_sdk_flag() {
        // S3 request-rate throttling (HTTP 503). Same SDK gap as
        // RequestTimeout — no `@retryable` trait, so the carve-out must
        // cover it.
        let err = service_err("SlowDown", None);
        assert!(provider_retry_allowed(
            SendClassification::Rejected,
            Idempotency::NotIdempotent,
            &err
        ));
    }

    #[test]
    fn transport_failures_retry() {
        // A transport failure is worth retrying when the operation's
        // generated resend policy permits it.
        let timeout: SdkError<MockServiceError, HttpResponse> =
            SdkError::timeout_error("hit deadline");
        assert!(provider_retry_allowed(
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent
            },
            Idempotency::ReadOnly,
            &timeout
        ));
    }

    #[test]
    fn not_sent_other_without_kind_does_not_retry() {
        let error = other_dispatch_err();

        assert!(!provider_retry_allowed(
            SendClassification::NotSent(Transience::Permanent),
            Idempotency::ReadOnly,
            &error
        ));
    }

    #[test]
    fn maybe_sent_other_without_kind_retries_only_when_resend_is_safe() {
        let error = other_dispatch_err();
        let classification = SendClassification::MaybeSent {
            final_attempt: FinalAttempt::Sent,
        };

        // Read-back's transience policy must stay separate from mutation resends.
        assert_eq!(Transience::of(&error), Transience::Permanent);
        for (idempotency, expected) in [
            (Idempotency::NotIdempotent, false),
            (Idempotency::ReadOnly, true),
            (Idempotency::Idempotent, true),
            (Idempotency::IdempotencyToken, true),
        ] {
            assert_eq!(
                provider_retry_allowed(classification, idempotency, &error),
                expected,
                "{idempotency:?}"
            );
        }
    }

    #[test]
    fn not_sent_retry_uses_typed_transience() {
        let error = other_dispatch_err();
        let permanent = SendClassification::NotSent(Transience::Permanent);
        let transient = SendClassification::NotSent(Transience::Transient);

        assert!(!provider_retry_allowed(
            permanent,
            Idempotency::NotIdempotent,
            &error
        ));
        // The SDK error shape alone rejects retries; typed transience must win.
        let transient_error: SdkError<MockServiceError, HttpResponse> =
            SdkError::construction_failure("request construction failed");
        assert!(provider_retry_allowed(
            transient,
            Idempotency::NotIdempotent,
            &transient_error
        ));
    }

    #[test]
    fn maybe_sent_operation_with_transient_final_attempt_retries() {
        let final_error: SdkError<MockServiceError, HttpResponse> =
            SdkError::construction_failure("request construction failed");

        assert!(provider_retry_allowed(
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::NotSent(Transience::Transient)
            },
            Idempotency::IdempotencyToken,
            &final_error,
        ));
    }

    #[test]
    fn maybe_sent_operation_with_permanent_final_attempt_does_not_retry() {
        let final_error = other_dispatch_err();

        assert!(!provider_retry_allowed(
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::NotSent(Transience::Permanent)
            },
            Idempotency::IdempotencyToken,
            &final_error,
        ));
    }

    /// Zero-delay policy so retry tests do not actually sleep.
    fn test_policy(max_attempts: u32) -> RetryPolicy {
        RetryPolicy {
            max_attempts,
            initial_delay_secs: 0,
            max_delay_secs: 0,
        }
    }

    #[tokio::test]
    async fn provider_retry_does_not_resend_non_idempotent_timeout() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Timeout);

        let result =
            retry_aws_operation(&diagnostics, test_policy(3), || MockCreateVpc(call.clone())).await;

        assert!(result.is_err());
        assert_eq!(call.attempts(), 1);
    }

    #[tokio::test]
    async fn provider_retry_resends_readonly_timeout() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Timeout);

        let result = retry_aws_operation(&diagnostics, test_policy(3), || {
            MockDescribeVpcs(call.clone())
        })
        .await;

        assert_eq!(result.expect("read-only resend succeeds"), "success");
        assert_eq!(call.attempts(), 2);
    }

    #[tokio::test]
    async fn provider_retry_does_not_retry_construction_failure() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Construction);

        let error = retry_aws_operation(&diagnostics, test_policy(3), || {
            MockDescribeVpcs(call.clone())
        })
        .await
        .expect_err("deterministic construction failures must terminate immediately");

        assert_eq!(
            error.classification(),
            SendClassification::NotSent(Transience::Permanent)
        );
        assert_eq!(call.attempts(), 1);
    }

    #[tokio::test]
    async fn provider_retry_does_not_resend_non_idempotent_response_error() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Response);

        let error =
            retry_aws_operation(&diagnostics, test_policy(3), || MockCreateVpc(call.clone()))
                .await
                .expect_err("a 4xx response parsing failure must not be resent");

        assert_eq!(call.attempts(), 1);
        assert_eq!(
            error.classification(),
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent
            }
        );
        assert!(matches!(&*error, SdkError::ResponseError(_)), "{error:?}");
    }

    #[tokio::test]
    async fn provider_retry_applies_the_same_token_to_every_rebuilt_request() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Timeout);
        let seen_tokens = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let token = ClientToken::new();

        let result = retry_aws_operation_with_token(&diagnostics, &token, test_policy(3), || {
            TokenOperation::new(
                MockCreateNatGateway {
                    call: call.clone(),
                    token: None,
                    seen_tokens: seen_tokens.clone(),
                },
                (),
            )
        })
        .await;

        assert_eq!(result.expect("token resend succeeds"), "success");
        assert_eq!(call.attempts(), 2);
        assert_eq!(
            seen_tokens.lock().expect("token lock").as_slice(),
            [token.as_str(), token.as_str()]
        );
    }

    #[tokio::test]
    async fn provider_retry_keeps_maybe_sent_after_throttling_exhaustion() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::scripted([
            MockFailure::Timeout,
            MockFailure::Service {
                code: "RequestLimitExceeded",
                retryable: Some(ErrorKind::ThrottlingError),
            },
            MockFailure::Service {
                code: "RequestLimitExceeded",
                retryable: Some(ErrorKind::ThrottlingError),
            },
        ]);
        let seen_tokens = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let token = ClientToken::new();

        let error = retry_aws_operation_with_token(&diagnostics, &token, test_policy(3), || {
            TokenOperation::new(
                MockCreateNatGateway {
                    call: call.clone(),
                    token: None,
                    seen_tokens: seen_tokens.clone(),
                },
                (),
            )
        })
        .await
        .expect_err("all provider attempts should fail");

        assert_eq!(call.attempts(), 3);
        assert_eq!(
            error.classification(),
            SendClassification::MaybeSent {
                final_attempt: FinalAttempt::Sent
            }
        );
        assert_eq!(
            seen_tokens.lock().expect("token lock").as_slice(),
            [token.as_str(), token.as_str(), token.as_str()]
        );
    }

    #[tokio::test]
    async fn provider_single_send_applies_the_token() {
        let call = MockCall::new(MockFailure::Timeout);
        let seen_tokens = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let token = ClientToken::new();

        let result = send_aws_operation_with_token(
            &token,
            TokenOperation::new(
                MockCreateNatGateway {
                    call: call.clone(),
                    token: None,
                    seen_tokens: seen_tokens.clone(),
                },
                (),
            ),
        )
        .await;

        assert!(result.is_err());
        assert_eq!(call.attempts(), 1);
        assert_eq!(
            seen_tokens.lock().expect("token lock").as_slice(),
            [token.as_str()]
        );
    }

    #[tokio::test]
    async fn provider_retry_resends_rejected_throttling() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Service {
            code: "RequestLimitExceeded",
            retryable: Some(ErrorKind::ThrottlingError),
        });

        let result =
            retry_aws_operation(&diagnostics, test_policy(3), || MockCreateVpc(call.clone())).await;

        assert_eq!(result.expect("throttled resend succeeds"), "success");
        assert_eq!(call.attempts(), 2);
    }

    #[tokio::test]
    async fn provider_retry_preserves_s3_operation_aborted_carve_out() {
        let session =
            carina_core::provider::ProviderPlan::state_only().test_session("aws", None, None);
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(&session);
        let call = MockCall::new(MockFailure::Service {
            code: "OperationAborted",
            retryable: None,
        });

        let result = retry_aws_operation(&diagnostics, test_policy(3), || {
            MockCreateBucket(call.clone())
        })
        .await;

        assert_eq!(
            result.expect("OperationAborted means AWS rejected the create"),
            "success"
        );
        assert_eq!(call.attempts(), 2);
    }

    #[test]
    fn default_retry_policy_budget() {
        // Reproduces carina-rs/carina-provider-aws#351: the previous
        // per-site budgets (3 attempts for most S3 deletes, 5 for
        // creates) were exhausted by S3 OperationAborted under load.
        // The single default must be larger.
        let p = RetryPolicy::default();
        assert_eq!(p.max_attempts, 8);
        assert_eq!(p.initial_delay_secs, 5);
        assert_eq!(p.max_delay_secs, 120);
    }

    #[test]
    fn retry_policy_delay_doubles_then_caps() {
        let p = RetryPolicy::default();
        // 5, 10, 20, 40, 80, then capped at 120.
        assert_eq!(p.delay_secs(1), 5);
        assert_eq!(p.delay_secs(2), 10);
        assert_eq!(p.delay_secs(3), 20);
        assert_eq!(p.delay_secs(4), 40);
        assert_eq!(p.delay_secs(5), 80);
        assert_eq!(p.delay_secs(6), 120, "delay must cap at max_delay_secs");
        assert_eq!(p.delay_secs(7), 120);
    }

    #[test]
    fn retry_policy_delay_does_not_overflow() {
        // A large attempt number must not panic via shift/mul overflow.
        let p = RetryPolicy::default();
        assert_eq!(p.delay_secs(100), 120);
    }
}
