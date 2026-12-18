#[cfg(any(target_arch = "wasm32", test))]
use std::collections::{BTreeMap, HashMap};

#[cfg(any(target_arch = "wasm32", test))]
use carina_plugin_sdk::types as proto;
#[cfg(any(target_arch = "wasm32", test))]
use carina_plugin_sdk::{
    CarinaProvider, CreateAttempt as SdkCreateAttempt, CreateStep as SdkCreateStep,
    CreateVerdict as SdkCreateVerdict, DeleteOutcome as SdkDeleteOutcome, DesiredResource,
    FoundRead, IssuedCreate as SdkIssuedCreate, NormalizedResource, Pending, PendingDelete,
    Poll as SdkPoll, PollAttempt as SdkPollAttempt, PollRequest, PollVerdict as SdkPollVerdict,
    Resume as SdkResume, ResumeAttempt as SdkResumeAttempt, ResumeStep as SdkResumeStep,
    ResumeVerdict as SdkResumeVerdict, ResumedCreate as SdkResumedCreate,
    UpdateOutcome as SdkUpdateOutcome,
};
#[cfg(any(target_arch = "wasm32", test))]
use carina_provider_protocol::OperationStep;

#[cfg(all(test, not(target_arch = "wasm32")))]
use carina_core::test_utils::provider_text::NativeWireFixture as _;

#[cfg(any(target_arch = "wasm32", test))]
use carina_core::protocol_convert;
#[cfg(any(target_arch = "wasm32", test))]
use carina_core::provider::{
    AppliedIdentifier as CoreAppliedIdentifier, AppliedState as CoreAppliedState,
    DeleteRequest as CoreDeleteRequest, Observation as CoreObservation, Provider,
    ProviderDirectiveSchema as CoreProviderDirectiveSchema, ProviderError as CoreProviderError,
    ProviderFactory, ReadOutcome as CoreReadOutcome, ReadRequest as CoreReadRequest,
    Sent as CoreSent,
};
#[cfg(any(target_arch = "wasm32", test))]
use carina_core::resource::{
    DataSource as CoreDataSource, Directives as CoreDirectives, Resource as CoreResource,
    Value as CoreValue,
};
#[cfg(any(target_arch = "wasm32", test))]
use carina_core::schema::{
    AssignabilityEdge, FunctionDeclaration, ReferenceForms, SchemaKind, SchemaRegistry,
    ValidatedConfigSchema, ValidatedResourceSchema,
};

#[cfg(any(target_arch = "wasm32", test))]
use carina_provider_aws::{
    AwsCreateAttempt, AwsCreateOperation, AwsCreatePoll, AwsCreateResume, AwsCreateToken,
    AwsDeleteToken, AwsIssuedCreate, AwsNormalizer, AwsPollAttempt, AwsProvider, AwsResumeAttempt,
    AwsResumedCreate, AwsUpdateToken, NonEmptyAttributeNames, UpdateResource,
};

#[cfg(any(target_arch = "wasm32", test))]
fn protocol_input_error(
    context: &'static str,
    error: protocol_convert::ProtocolConvertError,
) -> CoreProviderError {
    CoreProviderError::invalid_input_caused_by(context, error)
}

#[cfg(any(target_arch = "wasm32", test))]
fn protocol_output_error(
    context: &'static str,
    error: protocol_convert::ProtocolConvertError,
) -> CoreProviderError {
    CoreProviderError::internal_caused_by(context, error)
}

#[cfg(any(target_arch = "wasm32", test))]
fn wire_directives_to_core(directives: &proto::Directives) -> CoreDirectives {
    CoreDirectives::default()
        .with_force_delete(directives.force_delete)
        .with_create_before_destroy(directives.create_before_destroy)
        .with_prevent_destroy(directives.prevent_destroy)
}

#[cfg(any(target_arch = "wasm32", test))]
fn protocol_resource_to_core(
    resource: &proto::Resource,
) -> Result<CoreResource, protocol_convert::ProtocolConvertError> {
    let mut core = CoreResource::from_id(protocol_convert::protocol_to_resource_id(&resource.id));
    core.attributes = protocol_convert::protocol_to_core_value_map(&resource.attributes)?
        .into_iter()
        .collect();
    core.directives = wire_directives_to_core(&resource.directives);
    Ok(core)
}

#[cfg(any(target_arch = "wasm32", test))]
fn protocol_data_source_to_core(
    resource: &proto::Resource,
) -> Result<CoreDataSource, protocol_convert::ProtocolConvertError> {
    let id = protocol_convert::protocol_to_resource_id(&resource.id);
    let mut core = CoreDataSource::pending_with_provider(
        id.provider.clone(),
        id.resource_type.clone(),
        id.provider_instance.clone(),
    );
    core.id = id;
    core.attributes = protocol_convert::protocol_to_core_value_map(&resource.attributes)?
        .into_iter()
        .collect();
    core.directives = wire_directives_to_core(&resource.directives);
    Ok(core)
}

#[cfg(any(target_arch = "wasm32", test))]
fn read_outcome_to_proto(
    outcome: &CoreReadOutcome,
) -> Result<proto::ReadOutcome, CoreProviderError> {
    protocol_convert::try_read_outcome_to_protocol(outcome).map_err(|error| {
        let id = match outcome {
            CoreReadOutcome::NotFound { id } => id,
            CoreReadOutcome::Found { state } => state.id(),
        };
        protocol_output_error("failed to encode read result", error).for_resource(id.clone())
    })
}

#[cfg(any(target_arch = "wasm32", test))]
fn issued_create_attributes_to_proto(
    attributes: &HashMap<String, CoreValue>,
) -> Result<BTreeMap<String, proto::Value>, CoreProviderError> {
    let attributes = attributes
        .iter()
        .map(|(name, value)| {
            let known = value
                .knowledge(&carina_core::resource::knowledge::KnowledgeContext::validation())?
                .into_classification()
                .into_known()?;
            Ok((name.clone(), known))
        })
        .collect::<Result<HashMap<_, _>, carina_core::resource::knowledge::KnowledgeError>>()
        .map_err(|error| {
            CoreProviderError::internal_caused_by("failed to encode create result", error)
        })?;
    protocol_convert::try_core_to_protocol_value_map(&attributes)
        .map_err(|error| protocol_output_error("failed to encode create result", error))
}

#[cfg(any(target_arch = "wasm32", test))]
fn partial_create_attributes_to_proto(
    attributes: &HashMap<String, CoreValue>,
) -> Result<BTreeMap<String, proto::Value>, CoreProviderError> {
    let attributes = attributes
        .iter()
        .map(|(name, value)| {
            let known = value
                .knowledge(&carina_core::resource::knowledge::KnowledgeContext::validation())?
                .into_classification()
                .into_known()?;
            Ok((name.clone(), known))
        })
        .collect::<Result<HashMap<_, _>, carina_core::resource::knowledge::KnowledgeError>>()
        .map_err(|error| {
            CoreProviderError::internal_caused_by("failed to encode partial create result", error)
        })?;
    protocol_convert::try_core_to_protocol_value_map(&attributes)
        .map_err(|error| protocol_output_error("failed to encode partial create result", error))
}

#[cfg(any(target_arch = "wasm32", test))]
fn partial_read_diagnostic(
    reason: CoreProviderError,
    missing_attributes: NonEmptyAttributeNames,
) -> proto::PartialReadDiagnostic {
    // Keep the complete reason opaque until the guest protocol encoding seam.
    carina_core::provider::PartialReadDiagnostic::new(
        carina_core::provider_text::ProviderDiagnostic::new(reason),
        missing_attributes.into(),
    )
}

#[cfg(any(target_arch = "wasm32", test))]
fn resumed_state_to_proto(
    state: &CoreAppliedState,
) -> Result<proto::AppliedState, CoreProviderError> {
    protocol_convert::try_applied_state_to_protocol(state)
        .map_err(|error| protocol_output_error("failed to encode resumed create result", error))
}

#[cfg(any(target_arch = "wasm32", test))]
fn update_outcome_to_sdk(
    outcome: &carina_core::provider::UpdateOutcome,
    state_after_patch: proto::PersistedState,
    id: &carina_core::resource::ResourceId,
) -> Result<proto::UpdateOutcome, CoreProviderError> {
    use carina_core::provider::UpdateOutcomeKind;

    let (state, diagnostic) = match outcome.kind() {
        UpdateOutcomeKind::Success { state } => (state, None),
        UpdateOutcomeKind::PartialSuccess { state, diagnostic } => (state, Some(diagnostic)),
    };
    let mut attributes = protocol_convert::try_core_to_protocol_persisted_value_map(
        state.attributes(),
    )
    .map_err(|error| {
        protocol_output_error("failed to encode update result", error).for_resource(id.clone())
    })?;
    for (key, value) in state_after_patch.attributes {
        attributes.entry(key).or_insert(value);
    }
    let state = proto::AppliedPersistedState {
        id: protocol_convert::resource_id_to_protocol(state.id()),
        identifier: state.identifier().clone(),
        attributes,
    };
    Ok(match diagnostic {
        Some(diagnostic) => proto::UpdateOutcome::PartialSuccess {
            state,
            diagnostic: diagnostic.clone(),
        },
        None => proto::UpdateOutcome::Success { state },
    })
}

#[cfg(any(target_arch = "wasm32", test))]
fn update_step_to_sdk(
    result: carina_core::provider::ProviderResult<
        OperationStep<carina_core::provider::UpdateOutcome, CoreProviderError, AwsUpdateToken>,
    >,
    state_after_patch: proto::PersistedState,
    id: &carina_core::resource::ResourceId,
) -> Result<SdkUpdateOutcome<AwsUpdateToken>, CoreProviderError> {
    match result {
        Ok(OperationStep::Done(outcome)) => {
            update_outcome_to_sdk(&outcome, state_after_patch, id).map(SdkUpdateOutcome::Done)
        }
        Ok(OperationStep::Pending {
            pending,
            poll_after_secs,
            ..
        }) => Ok(SdkUpdateOutcome::Pending(Pending::new(
            pending,
            poll_after_secs,
        ))),
        Ok(OperationStep::Verdict(error)) | Err(error) => Err(error),
    }
}

#[cfg(any(target_arch = "wasm32", test))]
struct GuestCreateAttempt(SdkCreateAttempt);
#[cfg(any(target_arch = "wasm32", test))]
struct GuestPollAttempt(SdkPollAttempt);
#[cfg(any(target_arch = "wasm32", test))]
struct GuestIssuedCreate(SdkIssuedCreate);
#[cfg(any(target_arch = "wasm32", test))]
struct GuestPolledIssuedCreate(SdkIssuedCreate);
#[cfg(any(target_arch = "wasm32", test))]
struct GuestResumeAttempt(SdkResumeAttempt);
#[cfg(any(target_arch = "wasm32", test))]
struct GuestResumedCreate(SdkResumedCreate);

#[cfg(any(target_arch = "wasm32", test))]
fn observation_to_sdk(
    observation: CoreObservation,
) -> proto::Observation<proto::ReadOutcome, proto::ProviderError> {
    match observation {
        CoreObservation::Read(outcome) => match read_outcome_to_proto(&outcome) {
            Ok(outcome) => proto::Observation::Read(outcome),
            Err(error) => proto::Observation::ReadFailed(error),
        },
        CoreObservation::ReadFailed(error) => proto::Observation::ReadFailed(error),
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsCreateAttempt for GuestCreateAttempt {
    type Step = SdkCreateStep<AwsCreateToken>;
    type Verdict = SdkCreateVerdict<AwsCreateToken>;
    type Issued = GuestIssuedCreate;

    fn not_created(self, error: CoreProviderError) -> Self::Verdict {
        self.0.not_created(error)
    }

    fn issued(self, identifier: CoreAppliedIdentifier, sent: CoreSent) -> Self::Issued {
        GuestIssuedCreate(self.0.issued(identifier, sent))
    }

    fn pending(
        self,
        token: AwsCreateOperation,
        sent: CoreSent,
        poll_after_secs: u32,
    ) -> Result<Self::Step, Self::Verdict> {
        Ok(self.0.pending(token, sent, poll_after_secs))
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsPollAttempt for GuestPollAttempt {
    type Step = SdkCreateStep<AwsCreateToken>;
    type Verdict = SdkPollVerdict<AwsCreateToken>;
    type Issued = GuestPolledIssuedCreate;

    fn not_created(self, error: CoreProviderError) -> Self::Verdict {
        self.0.not_created(error)
    }

    fn preserve(self, token: AwsCreateOperation, error: CoreProviderError) -> Self::Verdict {
        let poll_after_secs = token.poll_after_secs();
        self.0.preserve(token, poll_after_secs, error)
    }

    fn issued(self, identifier: CoreAppliedIdentifier) -> Self::Issued {
        GuestPolledIssuedCreate(self.0.issued(identifier))
    }

    fn pending(
        self,
        token: AwsCreateOperation,
        poll_after_secs: u32,
    ) -> Result<Self::Step, Self::Verdict> {
        Ok(self.0.pending(token, poll_after_secs))
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsIssuedCreate for GuestPolledIssuedCreate {
    type Step = SdkCreateStep<AwsCreateToken>;
    type Verdict = SdkPollVerdict<AwsCreateToken>;

    fn identifier(&self) -> &CoreAppliedIdentifier {
        self.0.identifier()
    }

    fn succeeded(
        self,
        attributes: HashMap<String, CoreValue>,
    ) -> Result<Self::Step, Self::Verdict> {
        match issued_create_attributes_to_proto(&attributes) {
            Ok(attributes) => Ok(self.0.succeeded(attributes)),
            Err(error) => Err(self
                .0
                .identifier_reported(proto::Observation::ReadFailed(error.clone()), error)
                .into()),
        }
    }

    fn partial(
        self,
        attributes: HashMap<String, CoreValue>,
        reason: CoreProviderError,
        missing_attributes: NonEmptyAttributeNames,
    ) -> Result<Self::Step, Self::Verdict> {
        match partial_create_attributes_to_proto(&attributes) {
            Ok(attributes) => Ok(self.0.partial(
                attributes,
                partial_read_diagnostic(reason, missing_attributes),
            )),
            Err(error) => Err(self
                .0
                .identifier_reported(proto::Observation::ReadFailed(error.clone()), error)
                .into()),
        }
    }

    fn identifier_reported(
        self,
        observation: CoreObservation,
        error: CoreProviderError,
    ) -> Self::Verdict {
        self.0
            .identifier_reported(observation_to_sdk(observation), error)
            .into()
    }

    fn no_resource(self, error: CoreProviderError) -> Self::Verdict {
        self.0.no_resource(error).into()
    }

    fn pending(
        self,
        token: AwsCreateToken,
        poll_after_secs: u32,
    ) -> Result<Self::Step, Self::Verdict> {
        Ok(self.0.pending(token, poll_after_secs))
    }

    fn preserve(self, token: AwsCreateToken, error: CoreProviderError) -> Self::Verdict {
        let poll_after_secs = token.poll_after_secs();
        self.0.preserve(token, poll_after_secs, error).into()
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsIssuedCreate for GuestIssuedCreate {
    type Step = SdkCreateStep<AwsCreateToken>;
    type Verdict = SdkCreateVerdict<AwsCreateToken>;

    fn identifier(&self) -> &CoreAppliedIdentifier {
        self.0.identifier()
    }

    fn succeeded(
        self,
        attributes: HashMap<String, CoreValue>,
    ) -> Result<Self::Step, Self::Verdict> {
        match issued_create_attributes_to_proto(&attributes) {
            Ok(attributes) => Ok(self.0.succeeded(attributes)),
            Err(error) => Err(self
                .0
                .identifier_reported(proto::Observation::ReadFailed(error.clone()), error)),
        }
    }

    fn partial(
        self,
        attributes: HashMap<String, CoreValue>,
        reason: CoreProviderError,
        missing_attributes: NonEmptyAttributeNames,
    ) -> Result<Self::Step, Self::Verdict> {
        match partial_create_attributes_to_proto(&attributes) {
            Ok(attributes) => Ok(self.0.partial(
                attributes,
                partial_read_diagnostic(reason, missing_attributes),
            )),
            Err(error) => Err(self
                .0
                .identifier_reported(proto::Observation::ReadFailed(error.clone()), error)),
        }
    }

    fn identifier_reported(
        self,
        observation: CoreObservation,
        error: CoreProviderError,
    ) -> Self::Verdict {
        self.0
            .identifier_reported(observation_to_sdk(observation), error)
    }

    fn no_resource(self, error: CoreProviderError) -> Self::Verdict {
        self.0.no_resource(error)
    }

    fn pending(
        self,
        token: AwsCreateToken,
        poll_after_secs: u32,
    ) -> Result<Self::Step, Self::Verdict> {
        Ok(self.0.pending(token, poll_after_secs))
    }

    fn preserve(self, token: AwsCreateToken, error: CoreProviderError) -> Self::Verdict {
        let poll_after_secs = token.poll_after_secs();
        self.0.preserve(token, poll_after_secs, error)
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsResumeAttempt for GuestResumeAttempt {
    type Step = SdkResumeStep<AwsCreateToken>;
    type Verdict = SdkResumeVerdict<AwsCreateToken>;
    type Resumed = GuestResumedCreate;

    fn not_created(self, error: CoreProviderError) -> Self::Verdict {
        self.0.not_created(error)
    }

    fn preserve(self, token: AwsCreateOperation, error: CoreProviderError) -> Self::Verdict {
        let poll_after_secs = token.poll_after_secs();
        self.0.preserve(token, poll_after_secs, error)
    }

    fn issued(self, identifier: CoreAppliedIdentifier) -> Self::Resumed {
        GuestResumedCreate(self.0.issued(identifier))
    }

    fn pending(
        self,
        token: AwsCreateOperation,
        poll_after_secs: u32,
    ) -> Result<Self::Step, Self::Verdict> {
        Ok(self.0.pending(token, poll_after_secs))
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsResumedCreate for GuestResumedCreate {
    type Step = SdkResumeStep<AwsCreateToken>;
    type Verdict = SdkResumeVerdict<AwsCreateToken>;

    fn identifier(&self) -> &CoreAppliedIdentifier {
        self.0.identifier()
    }

    fn completed(self, state: CoreAppliedState) -> Result<Self::Step, Self::Verdict> {
        match resumed_state_to_proto(&state) {
            Ok(state) => Ok(self.0.completed(FoundRead::from_applied_state(state))),
            Err(error) => Err(self
                .0
                .identifier_reported(proto::Observation::ReadFailed(error.clone()), error)),
        }
    }

    fn partial(
        self,
        attributes: HashMap<String, CoreValue>,
        reason: CoreProviderError,
        missing_attributes: NonEmptyAttributeNames,
    ) -> Result<Self::Step, Self::Verdict> {
        match partial_create_attributes_to_proto(&attributes) {
            Ok(attributes) => Ok(self.0.partial(
                attributes,
                partial_read_diagnostic(reason, missing_attributes),
            )),
            Err(error) => Err(self
                .0
                .identifier_reported(proto::Observation::ReadFailed(error.clone()), error)),
        }
    }

    fn identifier_reported(
        self,
        observation: CoreObservation,
        error: CoreProviderError,
    ) -> Self::Verdict {
        self.0
            .identifier_reported(observation_to_sdk(observation), error)
    }

    fn no_resource(self, error: CoreProviderError) -> Self::Verdict {
        self.0.no_resource(error)
    }

    fn pending(
        self,
        token: AwsCreateToken,
        poll_after_secs: u32,
    ) -> Result<Self::Step, Self::Verdict> {
        Ok(self.0.pending(token, poll_after_secs))
    }

    fn preserve(self, token: AwsCreateToken, error: CoreProviderError) -> Self::Verdict {
        let poll_after_secs = token.poll_after_secs();
        self.0.preserve(token, poll_after_secs, error)
    }
}

#[cfg(any(target_arch = "wasm32", test))]
fn credentials_source_from_attrs(
    attrs: &BTreeMap<String, proto::Value>,
) -> Result<carina_aws_types::AwsCredentialsSource, carina_aws_types::MissingAwsKeys> {
    carina_aws_types::AwsCredentialsSource::from_declared_keys("aws", |name| {
        match attrs.get(name) {
            Some(proto::Value::String(value)) => Some(value.as_str()),
            _ => None,
        }
    })
}

#[cfg(any(target_arch = "wasm32", test))]
struct AwsProcessProvider {
    runtime: tokio::runtime::Runtime,
    provider: Option<AwsProvider>,
    normalizer: AwsNormalizer,
    #[cfg(not(target_arch = "wasm32"))]
    diagnostic_inputs: carina_core::provider::ProviderValidationInputs,
}

#[cfg(any(target_arch = "wasm32", test))]
impl Default for AwsProcessProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl AwsProcessProvider {
    fn new() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let runtime = carina_plugin_sdk::expect_diagnostic(
            tokio::runtime::Runtime::new()
                .map_err(carina_core::provider_text::ProviderDiagnostic::new),
        );
        #[cfg(target_arch = "wasm32")]
        let runtime = carina_plugin_sdk::expect_diagnostic(
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .map_err(carina_core::provider_text::ProviderDiagnostic::new),
        );
        Self {
            runtime,
            provider: None,
            normalizer: AwsNormalizer,
            #[cfg(not(target_arch = "wasm32"))]
            diagnostic_inputs: carina_core::provider::ProviderValidationInputs::for_schema("aws"),
        }
    }

    fn provider(&self) -> &AwsProvider {
        self.provider.as_ref().unwrap_or_else(|| {
            carina_plugin_sdk::panic_diagnostic(
                carina_core::provider_text::ProviderDiagnostic::message(
                    "Provider not initialized; call initialize() first".into(),
                ),
            )
        })
    }

    fn schema_registry() -> SchemaRegistry {
        carina_provider_aws::schemas::schema_registry()
    }
}

#[cfg(any(target_arch = "wasm32", test))]
impl CarinaProvider for AwsProcessProvider {
    type CreateToken = AwsCreateToken;
    type UpdateToken = AwsUpdateToken;
    type DeleteToken = AwsDeleteToken;

    fn info(&self) -> proto::ProviderInfo {
        proto::ProviderInfo {
            name: "aws".into(),
            display_name: "AWS provider".into(),
            capabilities: self.capabilities(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    fn schemas(&self) -> Vec<ValidatedResourceSchema> {
        carina_provider_aws::schemas::all_schemas()
    }

    fn functions(&self) -> Vec<FunctionDeclaration> {
        carina_provider_aws::schemas::functions()
    }

    fn call_function(
        &self,
        name: &str,
        args: Vec<proto::Value>,
    ) -> Result<proto::Value, proto::ProviderError> {
        self.runtime
            .block_on(self.provider().call_function(name, args))
    }

    fn reference_forms(&self) -> ReferenceForms {
        ReferenceForms::new()
    }

    fn assignability_edges(&self) -> Vec<AssignabilityEdge> {
        carina_provider_aws::schemas::assignability_edges()
    }

    fn resolve_references(
        &self,
        requests: Vec<proto::ReferenceRequest>,
    ) -> Result<Vec<Result<proto::ReferenceOutcome, proto::ReferenceError>>, proto::ProviderError>
    {
        Ok(self
            .runtime
            .block_on(self.provider().resolve_guest_references(requests)))
    }

    fn provider_config_attribute_types(&self) -> ValidatedConfigSchema {
        carina_provider_aws::AwsProviderFactory
            .schema_witness()
            .config()
            .clone()
    }

    fn validate_config(
        &self,
        attrs: &BTreeMap<String, proto::Value>,
    ) -> Result<(), proto::ProviderError> {
        // Region format/value validation is handled by the host via
        // `provider_config_attribute_types`. The provider-specific check
        // we add here is the cross-account guardrail: when `assume_role`
        // is present, its `role_arn` must target an account that is
        // listed in `allowed_account_ids` (when that list is configured).
        use carina_provider_aws::services::sts::account_guard::extract_string_list;
        use carina_provider_aws::services::sts::assume_role::{
            check_cross_account, extract_assume_role,
        };
        let core_attrs = protocol_convert::protocol_to_core_value_map(attrs).map_err(|error| {
            protocol_input_error("failed to decode provider configuration", error)
        })?;
        let assume_role = extract_assume_role(core_attrs.get("assume_role"))
            .map_err(CoreProviderError::invalid_input)?;
        if let Some(ar) = &assume_role {
            let allowed = extract_string_list(core_attrs.get("allowed_account_ids"));
            check_cross_account(&ar.role_arn, &allowed)
                .map_err(CoreProviderError::invalid_input)?;
        }
        Ok(())
    }

    fn initialize(
        &mut self,
        attrs: &BTreeMap<String, proto::Value>,
    ) -> Result<proto::ReferenceScope, proto::ProviderError> {
        use carina_provider_aws::services::sts::account_guard::extract_string_list;
        use carina_provider_aws::services::sts::assume_role::extract_assume_role;
        let source = credentials_source_from_attrs(attrs)
            .map_err(|error| CoreProviderError::invalid_input(error.to_string()))?;
        let core_attrs: carina_core::parser::ConfigurationAttributes<_> =
            protocol_convert::protocol_to_core_value_map(attrs)
                .map_err(|error| {
                    protocol_input_error("failed to decode provider configuration", error)
                })?
                .into_iter()
                .collect();
        let region = carina_core::utils::extract_region_from_attrs(&core_attrs, "ap-northeast-1");
        let allowed = extract_string_list(core_attrs.get("allowed_account_ids"));
        let forbidden = extract_string_list(core_attrs.get("forbidden_account_ids"));
        let assume_role = extract_assume_role(core_attrs.get("assume_role"))
            .map_err(CoreProviderError::invalid_input)?;
        #[cfg(target_arch = "wasm32")]
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::guest();
        #[cfg(not(target_arch = "wasm32"))]
        let diagnostics =
            carina_plugin_sdk::ProviderDiagnostics::for_validation(&self.diagnostic_inputs);
        let provider = self.runtime.block_on(AwsProvider::new_with_account_guard(
            &region,
            allowed,
            forbidden,
            assume_role,
            diagnostics,
            source,
        ));
        // Run the account guard before we accept this provider — fails
        // fast (before any read/plan/apply) when the credentials in use
        // point at the wrong AWS account.
        self.runtime.block_on(provider.verify_account_id())?;
        self.provider = Some(provider);
        // No ReferenceForm table is declared in this change. Reporting an
        // available scope would therefore add no capability, and discovering
        // the account must not introduce an otherwise unnecessary STS call.
        Ok(proto::ReferenceScope::Unavailable)
    }

    fn config_completions(&self) -> HashMap<String, Vec<proto::CompletionValue>> {
        HashMap::from([(
            "region".to_string(),
            carina_aws_types::region_completions("aws")
                .into_iter()
                .map(|c| proto::CompletionValue {
                    value: c.value,
                    description: c.description.to_string(),
                })
                .collect(),
        )])
    }

    fn identity_attributes(&self) -> Vec<String> {
        vec!["region".to_string()]
    }

    fn read(
        &self,
        id: &proto::ResourceId,
        identifier: &proto::AppliedIdentifier,
        _request: proto::ReadRequest,
    ) -> Result<proto::ReadOutcome, proto::ProviderError> {
        let core_id = protocol_convert::protocol_to_resource_id(id);
        let result =
            self.runtime
                .block_on(self.provider().read(&core_id, identifier, CoreReadRequest));
        match result {
            Ok(outcome) => read_outcome_to_proto(&outcome),
            Err(e) => Err(e),
        }
    }

    fn read_data_source(
        &self,
        resource: &proto::Resource,
    ) -> Result<proto::State, proto::ProviderError> {
        let core_data_source = protocol_data_source_to_core(resource).map_err(|error| {
            protocol_input_error("failed to decode data source", error)
                .for_resource(protocol_convert::protocol_to_resource_id(&resource.id))
        })?;
        let result = self
            .runtime
            .block_on(self.provider().read_data_source_resource(&core_data_source));
        match result {
            Ok(state) => protocol_convert::try_state_to_protocol(&state).map_err(|error| {
                protocol_output_error("failed to encode data-source read result", error)
                    .for_resource(core_data_source.id.clone())
            }),
            Err(e) => Err(e),
        }
    }

    fn create(
        &self,
        _id: &proto::ResourceId,
        request: proto::CreateRequest,
        attempt: SdkCreateAttempt,
    ) -> Result<SdkCreateStep<Self::CreateToken>, SdkCreateVerdict<Self::CreateToken>> {
        let core_resource = match protocol_resource_to_core(&request.resource) {
            Ok(resource) => resource,
            Err(error) => {
                let error = protocol_input_error("failed to decode create request", error)
                    .for_resource(protocol_convert::protocol_to_resource_id(
                        &request.resource.id,
                    ));
                return Err(attempt.not_created(error));
            }
        };
        let schemas = Self::schema_registry();
        let core_resource = match self.runtime.block_on(
            carina_core::executor::normalized::apply_desired_normalization(
                core_resource,
                &[],
                &self.normalizer,
                &schemas,
            ),
        ) {
            Ok(resource) => resource,
            Err(error) => return Err(attempt.not_created(error)),
        };
        self.runtime.block_on(
            self.provider()
                .create_step(&core_resource, GuestCreateAttempt(attempt)),
        )
    }

    fn poll_create(
        &self,
        _id: &proto::ResourceId,
        request: proto::CreateRequest,
        poll: SdkPoll<Self::CreateToken>,
        poll_request: PollRequest,
    ) -> Result<SdkCreateStep<Self::CreateToken>, SdkPollVerdict<Self::CreateToken>> {
        let core_resource = match protocol_resource_to_core(&request.resource) {
            Ok(resource) => resource,
            Err(error) => {
                let error = protocol_input_error("failed to decode create poll request", error)
                    .for_resource(protocol_convert::protocol_to_resource_id(
                        &request.resource.id,
                    ));
                return match poll {
                    SdkPoll::Unissued(attempt, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(attempt.preserve(token, poll_after_secs, error))
                    }
                    SdkPoll::Issued(issued, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(issued.preserve(token, poll_after_secs, error).into())
                    }
                };
            }
        };
        let schemas = Self::schema_registry();
        let core_resource = match self.runtime.block_on(
            carina_core::executor::normalized::apply_desired_normalization(
                core_resource,
                &[],
                &self.normalizer,
                &schemas,
            ),
        ) {
            Ok(resource) => resource,
            Err(error) => {
                return match poll {
                    SdkPoll::Unissued(attempt, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(attempt.preserve(token, poll_after_secs, error))
                    }
                    SdkPoll::Issued(issued, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(issued.preserve(token, poll_after_secs, error).into())
                    }
                };
            }
        };
        let poll = match poll {
            SdkPoll::Unissued(attempt, token) => {
                AwsCreatePoll::Unissued(GuestPollAttempt(attempt), token)
            }
            SdkPoll::Issued(issued, token) => {
                AwsCreatePoll::Issued(GuestPolledIssuedCreate(issued), token)
            }
        };
        self.runtime.block_on(self.provider().poll_create_step(
            core_resource.as_resource(),
            poll,
            poll_request,
        ))
    }

    fn resume_create(
        &self,
        _id: &proto::ResourceId,
        request: proto::CreateRequest,
        resume: SdkResume<Self::CreateToken>,
        poll_request: PollRequest,
    ) -> Result<SdkResumeStep<Self::CreateToken>, SdkResumeVerdict<Self::CreateToken>> {
        let core_resource = match protocol_resource_to_core(&request.resource) {
            Ok(resource) => resource,
            Err(error) => {
                let error = protocol_input_error("failed to decode create resume request", error)
                    .for_resource(protocol_convert::protocol_to_resource_id(
                        &request.resource.id,
                    ));
                return match resume {
                    SdkResume::Unissued(attempt, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(attempt.preserve(token, poll_after_secs, error))
                    }
                    SdkResume::Issued(resumed, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(resumed.preserve(token, poll_after_secs, error))
                    }
                };
            }
        };
        let schemas = Self::schema_registry();
        let core_resource = match self.runtime.block_on(
            carina_core::executor::normalized::apply_desired_normalization(
                core_resource,
                &[],
                &self.normalizer,
                &schemas,
            ),
        ) {
            Ok(resource) => resource,
            Err(error) => {
                return match resume {
                    SdkResume::Unissued(attempt, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(attempt.preserve(token, poll_after_secs, error))
                    }
                    SdkResume::Issued(resumed, token) => {
                        let poll_after_secs = token.poll_after_secs();
                        Err(resumed.preserve(token, poll_after_secs, error))
                    }
                };
            }
        };
        let resume = match resume {
            SdkResume::Unissued(attempt, token) => {
                AwsCreateResume::Unissued(GuestResumeAttempt(attempt), token)
            }
            SdkResume::Issued(resumed, token) => {
                AwsCreateResume::Issued(GuestResumedCreate(resumed), token)
            }
        };
        self.runtime.block_on(self.provider().resume_create_step(
            core_resource.as_resource(),
            resume,
            poll_request,
        ))
    }

    fn update(
        &self,
        id: &proto::ResourceId,
        identifier: &proto::AppliedIdentifier,
        request: proto::UpdateRequest,
    ) -> Result<SdkUpdateOutcome<Self::UpdateToken>, proto::ProviderError> {
        let core_id = protocol_convert::protocol_to_resource_id(id);
        let state_after_patch = request.state_after_patch();
        let core_from =
            protocol_convert::protocol_persisted_state_to_core(&request.from).map_err(|error| {
                protocol_input_error("failed to decode persisted update state", error)
                    .for_resource(core_id.clone())
            })?;
        let core_patch =
            protocol_convert::protocol_update_patch_to_core(&request.patch).map_err(|error| {
                protocol_input_error("failed to decode update patch", error)
                    .for_resource(core_id.clone())
            })?;
        let result = self.runtime.block_on(self.provider().update_step(
            &core_id,
            identifier,
            &core_from,
            &core_patch,
        ));
        update_step_to_sdk(result, state_after_patch, &core_id)
    }

    fn poll_update(
        &self,
        id: &proto::ResourceId,
        identifier: &proto::AppliedIdentifier,
        request: proto::UpdateRequest,
        pending: Pending<Self::UpdateToken>,
        poll_request: PollRequest,
    ) -> Result<SdkUpdateOutcome<Self::UpdateToken>, proto::ProviderError> {
        let core_id = protocol_convert::protocol_to_resource_id(id);
        let state_after_patch = request.state_after_patch();
        let state =
            protocol_convert::protocol_persisted_state_to_core(&request.from).map_err(|error| {
                protocol_input_error("failed to decode read-back update state", error)
                    .for_resource(core_id.clone())
            })?;
        let patch =
            protocol_convert::protocol_update_patch_to_core(&request.patch).map_err(|error| {
                protocol_input_error("failed to decode read-back update patch", error)
                    .for_resource(core_id.clone())
            })?;
        let resource = UpdateResource::new(&state, &patch);
        let result = self.runtime.block_on(self.provider().poll_update_step(
            &resource,
            identifier,
            pending.token,
            poll_request,
        ));
        update_step_to_sdk(result, state_after_patch, &core_id)
    }

    fn delete(
        &self,
        id: &proto::ResourceId,
        identifier: &proto::AppliedIdentifier,
        request: proto::DeleteRequest,
    ) -> Result<SdkDeleteOutcome<Self::DeleteToken>, proto::ProviderError> {
        let core_id = protocol_convert::protocol_to_resource_id(id);
        let schemas = Self::schema_registry();
        let Some(schema) = schemas.get("aws", &core_id.resource_type, SchemaKind::Resource) else {
            return Err(CoreProviderError::internal(
                "missing schema while resolving delete directives",
            )
            .for_resource(core_id));
        };
        let directives = wire_directives_to_core(&request.directives);
        let core_request = CoreDeleteRequest::resolve(
            &directives,
            CoreProviderDirectiveSchema::Available(schema.schema().as_schema()),
        );
        let result = self.runtime.block_on(self.provider().delete_step(
            &core_id,
            identifier,
            &core_request,
        ));
        match result {
            Ok(OperationStep::Done(())) => Ok(SdkDeleteOutcome::Deleted),
            Ok(OperationStep::Pending {
                pending,
                poll_after_secs,
                ..
            }) => Ok(SdkDeleteOutcome::Pending(PendingDelete {
                token: pending,
                poll_after_secs,
            })),
            Ok(OperationStep::Verdict(error)) => Err(error),
            Err(e) => Err(e),
        }
    }

    fn poll_delete(
        &self,
        id: &proto::ResourceId,
        _identifier: &proto::AppliedIdentifier,
        _request: proto::DeleteRequest,
        pending: PendingDelete<Self::DeleteToken>,
    ) -> Result<SdkDeleteOutcome<Self::DeleteToken>, proto::ProviderError> {
        let core_id = protocol_convert::protocol_to_resource_id(id);
        let result = self
            .runtime
            .block_on(self.provider().poll_delete_step(&core_id, pending.token));
        match result {
            Ok(OperationStep::Done(())) => Ok(SdkDeleteOutcome::Deleted),
            Ok(OperationStep::Pending {
                pending,
                poll_after_secs,
                ..
            }) => Ok(SdkDeleteOutcome::Pending(PendingDelete {
                token: pending,
                poll_after_secs,
            })),
            Ok(OperationStep::Verdict(error)) => Err(error),
            Err(e) => Err(e),
        }
    }

    fn normalize_desired(
        &self,
        resources: Vec<DesiredResource>,
    ) -> Result<Vec<NormalizedResource>, proto::ProviderError> {
        let mut normalized = Vec::with_capacity(resources.len());
        for resource in resources {
            let mut desired = resource.into_normalization()?;
            self.normalizer
                .normalize_desired_view(&mut desired.view())?;
            normalized.push(desired.finish()?);
        }
        Ok(normalized)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!(
        "carina-provider-aws no longer has a native provider transport; build the wasm32-wasip2 component"
    );
    std::process::exit(1);
}

#[cfg(target_arch = "wasm32")]
carina_plugin_sdk::export_provider!(
    AwsProcessProvider,
    http,
    egress: ["**.amazonaws.com", "**.amazonaws.com.cn"],
    credentials: {
        access_key_id: ["AWS_ACCESS_KEY_ID"],
        secret_access_key: ["AWS_SECRET_ACCESS_KEY"],
        session_token: ["AWS_SESSION_TOKEN"]
    }
);

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(test)]
mod tests {

    use super::*;
    use carina_core::resource::ConcreteValue;
    use carina_core::schema::{
        CompiledAttributeType, CustomValidator, RawShape, ResourceValidation,
        TypeIdentity as CoreTypeIdentity,
    };
    use carina_plugin_sdk::types::{TypeIdentity as WireTypeIdentity, ValidatorType};
    use carina_plugin_sdk::{ProviderSchemaCache, dispatch_custom_type_validation};

    #[test]
    fn kms_decrypt_native_and_process_function_declarations_match() {
        let native = carina_provider_aws::schemas::provider_schema_witness();
        let guest = AwsProcessProvider::new();
        let functions = guest.functions();
        assert_eq!(functions.len(), 1);
        assert_eq!(functions[0].name(), "kms.decrypt");
        let cache = ProviderSchemaCache::from_provider(&guest).expect("guest function admission");
        let native = protocol_convert::provider_schema_to_protocol(&native).unwrap();
        let guest = protocol_convert::provider_schema_to_protocol(cache.witness()).unwrap();
        assert_eq!(
            serde_json::to_value(native.functions).unwrap(),
            serde_json::to_value(guest.functions).unwrap()
        );
    }

    #[tokio::test]
    async fn declared_key_attrs_become_signing_credentials() {
        use aws_credential_types::provider::ProvideCredentials;
        use carina_plugin_sdk::ProviderDiagnostics;

        let inputs = carina_core::provider::ProviderValidationInputs::for_schema("aws");
        for token in [None, Some("attrs-token-fixture")] {
            let mut attrs = BTreeMap::from([
                (
                    "access_key_id".into(),
                    proto::Value::String("attrs-access-fixture".into()),
                ),
                (
                    "secret_access_key".into(),
                    proto::Value::String("attrs-secret-fixture".into()),
                ),
            ]);
            if let Some(token) = token {
                attrs.insert("session_token".into(), proto::Value::String(token.into()));
            }
            let config = carina_aws_types::AwsSdkConfig::from_source(
                aws_types::SdkConfig::builder().build(),
                credentials_source_from_attrs(&attrs).unwrap(),
                ProviderDiagnostics::for_validation(&inputs),
            );
            let credentials = config
                .sdk_config()
                .credentials_provider()
                .unwrap()
                .provide_credentials()
                .await
                .unwrap();
            assert_eq!(credentials.access_key_id(), "attrs-access-fixture");
            assert_eq!(credentials.secret_access_key(), "attrs-secret-fixture");
            assert_eq!(credentials.session_token(), token);
        }
    }

    #[test]
    fn initialize_without_declared_keys_returns_missing_key_message() {
        let mut process = AwsProcessProvider::new();
        let error = process
            .initialize(&BTreeMap::new())
            .expect_err("missing keys must reject initialization");
        assert_eq!(
            error.to_wire().message,
            "provider aws: no AWS credentials: AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are not set.\n\
Providers read keys only from AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and AWS_SESSION_TOKEN; a profile named in AWS_PROFILE is not used by providers, even though the S3 state backend can use it.\n\
Export the keys first, for example:\n  eval \"$(aws configure export-credentials --profile <profile> --format env)\"\n\
or run carina under `aws-vault exec <profile> --`."
        );
        assert!(process.provider.is_none());
    }

    #[test]
    fn vpn_gateway_legacy_asn_validation_dispatches_through_sdk_bridge() {
        let cache = ProviderSchemaCache::from_provider(&AwsProcessProvider::new())
            .expect("AWS schemas must build a dispatch table");
        let vgw = cache
            .schemas()
            .iter()
            .find(|schema| schema.parts().resource_type == "ec2.VpnGateway")
            .unwrap();
        let RawShape::Int {
            identity_layer:
                carina_core::schema::IntIdentityParts {
                    identity: Some(identity),
                    ..
                },
            ..
        } = vgw.parts().attributes["amazon_side_asn"]
            .attr_type()
            .raw_shape()
        else {
            panic!("VGW ASN must remain an identified Int")
        };
        let vgw_identity = wire_identity(identity);
        let tgw_identity = wire_identity(&CoreTypeIdentity::new(
            Some("aws"),
            ["ec2"],
            "AmazonSideAsn",
        ));
        for asn in [7224, 9059, 10124, 17493] {
            let text = asn.to_string();
            dispatch_custom_type_validation(&cache, &vgw_identity, &text)
                .unwrap_or_else(|error| panic!("VGW legacy ASN {asn}: {error}"));
            assert!(dispatch_custom_type_validation(&cache, &tgw_identity, &text).is_err());
        }
        for asn in [64511, 65535] {
            assert!(
                dispatch_custom_type_validation(&cache, &vgw_identity, &asn.to_string()).is_err()
            );
        }
    }

    #[test]
    fn native_and_wasm_guest_assignability_edges_match() {
        let native = carina_provider_aws::AwsProviderFactory.schema_witness();
        let guest = AwsProcessProvider::new();
        assert_eq!(native.assignability_edges(), guest.assignability_edges());
        let expected = [carina_core::schema::AssignabilityEdge::new(
            CoreTypeIdentity::new(Some("aws"), ["ec2", "Vpc"], "Ipv4Cidr"),
            CoreTypeIdentity::new(Some("aws"), ["ec2", "Subnet"], "Ipv4Cidr"),
        )
        .expect("distinct VPC and Subnet CIDR identities")];
        assert_eq!(native.assignability_edges(), expected.as_slice());

        // export_provider!'s schemas export uses this same cache and serializer.
        let cache = ProviderSchemaCache::from_provider(&guest).expect("guest schema cache");
        let json = carina_plugin_sdk::provider_schema_to_json(cache.witness())
            .expect("guest schema export");
        let exported: proto::ProviderSchemaEnvelope =
            serde_json::from_str(&json).expect("protocol 23 schema envelope");
        let native_wire = protocol_convert::provider_schema_to_protocol(&native)
            .expect("native schema projection");
        assert_eq!(
            exported.assignability_edges,
            native_wire.assignability_edges
        );
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum CallbackScalar {
        String,
        Int,
        Float,
    }

    struct CallbackBinding {
        scalar: CallbackScalar,
        callbacks: Vec<CustomValidator>,
    }

    fn wire_identity(identity: &CoreTypeIdentity) -> WireTypeIdentity {
        WireTypeIdentity {
            provider: identity.provider.clone().unwrap_or_default(),
            segments: identity.segments.clone(),
            kind: identity.kind.clone(),
        }
    }

    fn scalar_kind(attribute_type: &CompiledAttributeType) -> CallbackScalar {
        match attribute_type.raw_shape() {
            RawShape::String { .. } | RawShape::Reference { .. } => CallbackScalar::String,
            RawShape::Int { .. } => CallbackScalar::Int,
            RawShape::Float { .. } => CallbackScalar::Float,
            RawShape::Enum { base, .. } => scalar_kind(base),
            shape => panic!("callback identity must refine a scalar, got {shape:?}"),
        }
    }

    fn record_callback(
        bindings: &mut BTreeMap<CoreTypeIdentity, CallbackBinding>,
        identity: &CoreTypeIdentity,
        scalar: CallbackScalar,
        callback: &CustomValidator,
    ) {
        let binding = bindings
            .entry(identity.clone())
            .or_insert_with(|| CallbackBinding {
                scalar,
                callbacks: Vec::new(),
            });
        assert_eq!(
            binding.scalar, scalar,
            "identity {identity} has conflicting scalar kinds in validated witnesses"
        );
        binding.callbacks.push(callback.clone());
    }

    fn collect_callbacks(
        attribute_type: &CompiledAttributeType,
        bindings: &mut BTreeMap<CoreTypeIdentity, CallbackBinding>,
    ) {
        match attribute_type.raw_shape() {
            RawShape::String {
                identity_layer:
                    carina_core::schema::StringIdentityParts {
                        identity, validate, ..
                    },
                ..
            }
            | RawShape::Int {
                identity_layer:
                    carina_core::schema::IntIdentityParts {
                        identity, validate, ..
                    },
                ..
            }
            | RawShape::Float {
                identity, validate, ..
            } => {
                if let Some(callback) = validate {
                    let identity =
                        identity.expect("validated callback-bearing scalar must carry an identity");
                    record_callback(bindings, identity, scalar_kind(attribute_type), callback);
                }
            }
            RawShape::Enum {
                identity, validate, ..
            } => {
                if let Some(callback) = validate {
                    record_callback(bindings, identity, scalar_kind(attribute_type), callback);
                }
            }
            RawShape::List { element_type, .. } => collect_callbacks(element_type, bindings),
            RawShape::Map {
                key,
                value,
                constraints: _,
            } => {
                collect_callbacks(key, bindings);
                collect_callbacks(value, bindings);
            }
            RawShape::Struct { fields, .. } => {
                for field in fields {
                    collect_callbacks(field.field_type(), bindings);
                }
            }
            RawShape::Union(members) => {
                for member in members {
                    collect_callbacks(member, bindings);
                }
            }
            RawShape::UnloadedSchemaType(unloaded) => panic!(
                "callback collection requires a loaded schema type for {}",
                unloaded.identity(),
            ),
            RawShape::Bool | RawShape::Duration | RawShape::Ref(_) | RawShape::Reference { .. } => {
            }
        }
    }

    fn bridge_probe(scalar: CallbackScalar, text: &str) -> CoreValue {
        match scalar {
            CallbackScalar::String => {
                CoreValue::Concrete(ConcreteValue::String(text.to_string().into()))
            }
            CallbackScalar::Int => CoreValue::Concrete(ConcreteValue::Int(
                text.parse().expect("integer bridge probe"),
            )),
            CallbackScalar::Float => CoreValue::Concrete(ConcreteValue::Float(
                carina_core::FiniteF64::new(text.parse().expect("float bridge probe"))
                    .expect("finite float bridge probe"),
            )),
        }
    }

    fn probe_texts(scalar: CallbackScalar) -> &'static [&'static str] {
        match scalar {
            CallbackScalar::String => &[
                "",
                "__carina_sdk_bridge_probe__",
                "not-an-arn",
                "sg-reserved",
                "0",
                "xn--carina588.carina-rs.dev",
                "ab--carina588.carina-rs.dev",
                "carina588-ok.carina-rs.dev",
                "a--b.example.com",
            ],
            CallbackScalar::Int => &["0", "-1", "1", "9223372036854775807"],
            CallbackScalar::Float => &["0", "-1", "1", "1.5"],
        }
    }

    fn valid_bridge_sample(identity: &CoreTypeIdentity) -> &'static str {
        if let Some(aws_type) = carina_aws_types::AwsType::ALL
            .iter()
            .copied()
            .find(|aws_type| aws_type.identity() == *identity)
        {
            assert!(
                aws_type.has_validator(),
                "callback-bearing identity {identity} must be declared validated"
            );
            return aws_type.valid_sample();
        }

        assert!(
            identity.provider.is_none() && identity.segments.is_empty(),
            "validated identity {identity} is neither an AWS catalog row nor a core built-in"
        );
        match identity.kind.as_str() {
            "Email" => "user@example.com",
            "Ipv4Address" => "192.0.2.1",
            "Ipv4Cidr" => "10.0.0.0/16",
            "Ipv6Cidr" => "2001:db8::/32",
            kind => panic!("core built-in validator {kind} needs a bridge sample"),
        }
    }

    fn declared_validators(
        schema: &ValidatedResourceSchema,
    ) -> &[carina_provider_protocol::types::ValidatorType] {
        match schema.parts().validation {
            ResourceValidation::Declared(validators) => validators,
            ResourceValidation::None => &[],
        }
    }

    fn out_of_range_duration_attributes() -> HashMap<String, CoreValue> {
        HashMap::from([(
            "value".to_string(),
            CoreValue::Concrete(ConcreteValue::Duration(std::time::Duration::from_secs(
                u64::MAX,
            ))),
        )])
    }

    fn out_of_range_duration_state() -> CoreAppliedState {
        carina_provider_aws::out_of_range_duration_applied_state_for_protocol_test()
    }

    fn assert_typed_conversion_error(error: CoreProviderError, message: &str) {
        assert!(
            error
                .detail()
                .cause()
                .is_some_and(|cause| cause.is::<protocol_convert::ProtocolConvertError>()),
            "typed protocol-conversion cause must be retained: {error:?}"
        );
        let error = error.to_wire();
        assert_eq!(
            error.kind,
            carina_provider_protocol::types::ProviderErrorKind::Internal
        );
        assert_eq!(error.message, message);
        assert!(
            error.cause.as_deref().is_some_and(|cause| cause
                .contains("duration in seconds does not fit the provider protocol integer domain")),
            "protocol-conversion cause must name the out-of-range duration: {error:?}"
        );
    }

    #[test]
    fn out_of_range_duration_read_output_surfaces_as_a_provider_error() {
        let error = read_outcome_to_proto(&CoreReadOutcome::Found {
            state: out_of_range_duration_state(),
        })
        .expect_err("out-of-range duration in provider output must be rejected without panicking");
        assert_typed_conversion_error(error, "failed to encode read result");
    }

    #[test]
    fn out_of_range_duration_issued_create_output_surfaces_as_a_provider_error() {
        let error = issued_create_attributes_to_proto(&out_of_range_duration_attributes());
        assert_typed_conversion_error(
            error.expect_err("out-of-range duration in issued-create output must be rejected"),
            "failed to encode create result",
        );
    }

    #[test]
    fn out_of_range_duration_partial_create_output_surfaces_as_a_provider_error() {
        let error = partial_create_attributes_to_proto(&out_of_range_duration_attributes());
        assert_typed_conversion_error(
            error.expect_err("out-of-range duration in partial-create output must be rejected"),
            "failed to encode partial create result",
        );
    }

    #[test]
    fn partial_read_wire_keeps_opaque_reason_and_all_missing_attributes() {
        use carina_core::provider_text::ProviderText;
        use carina_core::test_utils::provider_text::context;

        let reason = CoreProviderError::api_error_caused_by(
            ProviderText::new("partial-wire-private")
                .with_redaction(context(&["partial-wire-private"]).session().redaction_set()),
            std::io::Error::other("typed read-back cause"),
        )
        .with_operation("s3.HeadBucket")
        .with_status(503);
        let missing = vec!["second".into(), "first".into()].try_into().unwrap();
        let diagnostic = partial_read_diagnostic(reason, missing).to_wire();

        assert_eq!(
            diagnostic.reason,
            "(secret)\n  operation: s3.HeadBucket\n  status: 503\n  cause: typed read-back cause"
        );
        assert_eq!(diagnostic.missing_attributes, ["first", "second"]);
    }

    #[test]
    fn out_of_range_duration_resumed_create_output_surfaces_as_a_provider_error() {
        let error = resumed_state_to_proto(&out_of_range_duration_state())
            .expect_err("out-of-range duration in resumed-create output must be rejected");
        assert_typed_conversion_error(error, "failed to encode resumed create result");
    }

    #[test]
    fn out_of_range_duration_update_output_surfaces_as_a_provider_error() {
        let state = out_of_range_duration_state();
        let id = state.id().clone();
        let outcome = carina_core::provider::UpdateOutcome::success(state);
        let state_after_patch = proto::PersistedState {
            id: protocol_convert::resource_id_to_protocol(&id),
            identifier: None,
            attributes: BTreeMap::new(),
            exists: true,
        };
        let error = update_outcome_to_sdk(&outcome, state_after_patch, &id)
            .expect_err("out-of-range duration in update output must be rejected");
        assert_typed_conversion_error(error, "failed to encode update result");
    }

    #[test]
    fn update_result_keeps_partial_cause_and_persisted_write_only_attributes() {
        use carina_core::provider::UpdateOutcome;
        use carina_core::provider_text::{ProviderDiagnostic, Retryability};

        let id = carina_core::resource::ResourceId::with_provider_identity(
            "aws",
            "s3.Bucket",
            "partial",
            None,
        );
        let carina_core::provider::CreateOutcomeKind::Success { state } =
            carina_core::test_utils::provider_text::create_attempt_for_test(id.clone())
                .issued(
                    CoreAppliedIdentifier::new("created").unwrap(),
                    CoreSent::AllRequestAttributes,
                )
                .succeeded(HashMap::from([(
                    "observed".into(),
                    CoreValue::Concrete(ConcreteValue::String("fresh".into())),
                )]))
                .into_kind()
        else {
            panic!("the fixture must complete its create");
        };
        let reason = CoreProviderError::api_error_caused_by(
            "update read-back failed",
            std::io::Error::other("typed update cause"),
        )
        .with_retryability(Retryability::Transient);
        let outcome = UpdateOutcome::partial_success(
            state,
            ProviderDiagnostic::new(reason),
            vec!["result".into()].try_into().unwrap(),
        );
        let state_after_patch = proto::PersistedState {
            id: protocol_convert::resource_id_to_protocol(&id),
            identifier: None,
            attributes: BTreeMap::from([
                (
                    "observed".into(),
                    proto::PersistedValue::String("stale".into()),
                ),
                (
                    "write_only".into(),
                    proto::PersistedValue::String("retained".into()),
                ),
            ]),
            exists: true,
        };
        let proto::UpdateOutcome::PartialSuccess { state, diagnostic } =
            update_outcome_to_sdk(&outcome, state_after_patch, &id).unwrap()
        else {
            panic!("an incomplete update must retain its diagnostic");
        };
        assert_eq!(
            state.attributes["observed"],
            proto::PersistedValue::String("fresh".into())
        );
        assert_eq!(
            state.attributes["write_only"],
            proto::PersistedValue::String("retained".into())
        );
        assert_eq!(diagnostic.missing_attributes(), ["result"]);
        assert_eq!(
            diagnostic.diagnostic().retryability(),
            Retryability::Transient
        );
        assert!(diagnostic.diagnostic().source_is::<std::io::Error>());
    }

    #[test]
    fn schemas_include_tags_validator_for_tagged_resources() {
        let provider = AwsProcessProvider::new();
        let schemas = provider.schemas();
        let bucket = schemas
            .iter()
            .find(|schema| schema.parts().resource_type == "s3.Bucket")
            .expect("s3.bucket schema should exist");
        assert!(
            declared_validators(bucket).contains(&ValidatorType::TagsKeyValueCheck),
            "s3.bucket should have TagsKeyValueCheck validator"
        );
    }

    #[test]
    fn schemas_exclude_tags_validator_for_untagged_resources() {
        let provider = AwsProcessProvider::new();
        let schemas = provider.schemas();
        let configs = carina_provider_aws::schemas::generated::configs();
        if let Some(untagged) = configs.iter().find(|c| !c.has_tags) {
            let schema = schemas
                .iter()
                .find(|schema| schema.parts().resource_type == untagged.resource_type_name)
                .expect("untagged schema should exist");
            assert!(
                !declared_validators(schema).contains(&ValidatorType::TagsKeyValueCheck),
                "untagged resource should not have TagsKeyValueCheck"
            );
        }
    }

    #[test]
    fn schemas_include_iam_role_and_logs_log_group() {
        let provider = AwsProcessProvider::new();
        let schemas = provider.schemas();
        assert!(
            schemas
                .iter()
                .any(|schema| schema.parts().resource_type == "iam.Role"),
            "iam.Role schema should be registered"
        );
        assert!(
            schemas
                .iter()
                .any(|schema| schema.parts().resource_type == "logs.LogGroup"),
            "logs.LogGroup schema should be registered"
        );
    }

    #[test]
    fn every_callback_bearing_witness_dispatches_through_the_sdk_bridge() {
        let provider = AwsProcessProvider::new();
        let expected_schema_count = carina_provider_aws::schemas::generated::configs().len();
        let cache = ProviderSchemaCache::from_provider(&provider)
            .expect("every AWS resource and config schema must pass admission");

        assert_eq!(cache.schemas().len(), expected_schema_count);
        let mut bindings = BTreeMap::new();
        for schema in cache.schemas() {
            let parts = schema.parts();
            for attribute in parts.attributes.values() {
                collect_callbacks(attribute.attr_type(), &mut bindings);
            }
            for definition in parts.defs.values() {
                collect_callbacks(definition, &mut bindings);
            }
        }
        for attribute_type in cache.config().parts().values() {
            collect_callbacks(attribute_type, &mut bindings);
        }

        assert!(
            !bindings.is_empty(),
            "generated resource and config witnesses must expose callback-bearing identities"
        );
        for (identity, binding) in bindings {
            let sample = valid_bridge_sample(&identity);
            let sample_value = bridge_probe(binding.scalar, sample);
            assert!(
                binding
                    .callbacks
                    .iter()
                    .all(|callback| callback(&sample_value).is_ok()),
                "valid sample {sample:?} must pass every direct callback for {identity}"
            );
            dispatch_custom_type_validation(&cache, &wire_identity(&identity), sample)
                .unwrap_or_else(|error| {
                    panic!(
                        "valid sample {sample:?} must pass the SDK bridge for {identity}: {error}"
                    )
                });

            let mut rejected_by_both = false;
            for text in probe_texts(binding.scalar) {
                let value = bridge_probe(binding.scalar, text);
                let direct = binding
                    .callbacks
                    .iter()
                    .all(|callback| callback(&value).is_ok());
                let bridged =
                    dispatch_custom_type_validation(&cache, &wire_identity(&identity), text)
                        .is_ok();
                assert_eq!(
                    bridged, direct,
                    "SDK dispatch for {identity} diverged from its validated witness callbacks on {text:?}"
                );
                rejected_by_both |= !direct && !bridged;
            }
            assert!(
                rejected_by_both,
                "at least one invalid probe must be rejected directly and through the SDK bridge for {identity}"
            );
        }
    }

    #[test]
    fn organizations_account_email_witness_dispatches_through_the_sdk_bridge() {
        let provider = AwsProcessProvider::new();
        let cache = ProviderSchemaCache::from_provider(&provider)
            .expect("AWS schemas must build a dispatch table");
        let row = carina_aws_types::AwsType::OrganizationsAccountEmail;
        for (resource, field) in [
            ("organizations.Account", "email"),
            ("organizations.Organization", "master_account_email"),
        ] {
            let schema = cache
                .schemas()
                .iter()
                .find(|schema| schema.parts().resource_type == resource)
                .unwrap();
            let RawShape::String {
                identity_layer:
                    carina_core::schema::StringIdentityParts {
                        identity: Some(identity),
                        pattern,
                        length,
                        validate: Some(_),
                        ..
                    },
                ..
            } = schema.parts().attributes[field].attr_type().raw_shape()
            else {
                panic!("{resource}.{field} must carry the shared email validator");
            };
            assert_eq!(identity, &row.identity());
            assert!(pattern.is_none());
            assert_eq!(length, Some((Some(6), Some(64))));
        }
        let identity = wire_identity(&row.identity());
        for valid in [
            "ab@c.d".to_string(),
            format!("{}@b.com", "a".repeat(58)),
            row.valid_sample().to_string(),
        ] {
            dispatch_custom_type_validation(&cache, &identity, &valid)
                .unwrap_or_else(|error| panic!("valid email {valid:?}: {error}"));
        }
        for invalid in ["not-an-email", "user@b..com"] {
            assert!(
                dispatch_custom_type_validation(&cache, &identity, invalid).is_err(),
                "invalid semantic email: {invalid}"
            );
        }
        let field = cache
            .schemas()
            .iter()
            .find(|s| s.parts().resource_type == "organizations.Account")
            .unwrap()
            .effective_attribute("email")
            .unwrap();
        for outside_length in ["a@b.c".to_string(), format!("{}@b.com", "a".repeat(59))] {
            dispatch_custom_type_validation(&cache, &identity, &outside_length)
                .expect("semantic-only callback");
            let input: CoreValue =
                CoreValue::Concrete(ConcreteValue::String(outside_length.into()));
            assert!(
                field.validate(&input).is_err(),
                "portable identity length is enforced alongside the callback"
            );
        }
    }

    #[test]
    fn iam_role_name_identity_constraints_are_portable() {
        let provider = AwsProcessProvider::new();
        let cache = ProviderSchemaCache::from_provider(&provider)
            .expect("AWS schemas must build a dispatch table");
        let row = carina_aws_types::AwsType::IamRoleName;
        let expected = row.identity();
        let role = cache
            .schemas()
            .iter()
            .find(|schema| schema.parts().resource_type == "iam.Role")
            .expect("generated Role schema");
        let RawShape::String {
            identity_layer:
                carina_core::schema::StringIdentityParts {
                    identity: Some(identity),
                    pattern,
                    length,
                    validate: None,
                    ..
                },
            ..
        } = role.parts().attributes["role_name"].attr_type().raw_shape()
        else {
            panic!("role_name must be the shared validated String");
        };
        assert_eq!(identity, &expected);
        assert_eq!(
            pattern.map(carina_core::schema::PatternSpec::as_str),
            Some(r"^[A-Za-z0-9_+=,.@-]+\z")
        );
        assert_eq!(length, Some((Some(1), Some(64))));
        let field = role.effective_attribute("role_name").unwrap();
        let identity = wire_identity(&expected);
        for valid in [
            row.valid_sample().to_string(),
            "AWSReservedSSO_AdministratorAccess_0123456789abcdef".to_string(),
            "AZaz09_+=,.@-".to_string(),
            "a".repeat(64),
        ] {
            dispatch_custom_type_validation(&cache, &identity, &valid)
                .unwrap_or_else(|error| panic!("valid role name {valid:?}: {error}"));
        }
        for invalid in [
            "".to_string(),
            "bad name".to_string(),
            "a".repeat(65),
            "valid\n".to_string(),
            "rôle".to_string(),
        ] {
            dispatch_custom_type_validation(&cache, &identity, &invalid)
                .expect("no semantic callback needed");
            let input: CoreValue =
                CoreValue::Concrete(ConcreteValue::String(invalid.clone().into()));
            assert!(
                field.validate(&input).is_err(),
                "invalid role name {invalid:?}"
            );
        }
    }

    #[test]
    fn logs_log_group_retention_witness_dispatches_through_the_sdk_bridge() {
        let provider = AwsProcessProvider::new();
        let cache = ProviderSchemaCache::from_provider(&provider)
            .expect("AWS schemas must build a dispatch table");
        let row = carina_aws_types::AwsType::LogsLogGroupRetentionInDays;
        let expected = row.identity();
        let logs = cache
            .schemas()
            .iter()
            .find(|schema| schema.parts().resource_type == "logs.LogGroup")
            .expect("generated LogGroup schema");
        let RawShape::Int {
            identity_layer:
                carina_core::schema::IntIdentityParts {
                    identity: Some(identity),
                    range: None,
                    validate: Some(_),
                },
            ..
        } = logs.parts().attributes["retention_in_days"]
            .attr_type()
            .raw_shape()
        else {
            panic!("retention must be the shared validated Int");
        };
        assert_eq!(identity, &expected);
        let identity = wire_identity(&expected);
        dispatch_custom_type_validation(&cache, &identity, "30")
            .expect("member must pass SDK dispatch as an integer");
        let error = dispatch_custom_type_validation(&cache, &identity, "2")
            .expect_err("non-member must fail SDK dispatch")
            .to_string();
        let values = row.allowed_int_values().expect("integer enum values");
        assert!(error.contains("allowed values"), "{error}");
        assert!(error.contains(&format!("{values:?}")), "{error}");
    }

    #[test]
    fn region_config_witness_dispatches_through_the_sdk_bridge() {
        let provider = AwsProcessProvider::new();
        let cache = ProviderSchemaCache::from_provider(&provider)
            .expect("AWS schemas must build a dispatch table");
        let expected = carina_aws_types::AwsType::Region.identity();
        let region = cache
            .config()
            .parts()
            .get("region")
            .expect("provider config must declare region");
        let RawShape::Enum { identity, .. } = region.raw_shape() else {
            panic!("provider config region must be an identity-bearing enum");
        };
        assert_eq!(identity, &expected);

        let identity = wire_identity(&expected);
        dispatch_custom_type_validation(&cache, &identity, "ap-northeast-1")
            .expect("a valid AWS Region must pass its witness callback");
        assert!(
            dispatch_custom_type_validation(&cache, &identity, "not-a-region").is_err(),
            "an invalid AWS Region must fail witness-derived dispatch"
        );
    }

    #[test]
    fn generated_availability_zone_witness_dispatches_through_the_sdk_bridge() {
        let provider = AwsProcessProvider::new();
        let cache = ProviderSchemaCache::from_provider(&provider)
            .expect("AWS schemas must build a dispatch table");
        let expected = carina_aws_types::AwsType::AvailabilityZone.identity();
        let subnet = cache
            .schemas()
            .iter()
            .find(|schema| schema.parts().resource_type == "ec2.Subnet")
            .expect("generated ec2.Subnet schema");
        let availability_zone = subnet
            .parts()
            .attributes
            .get("availability_zone")
            .expect("generated ec2.Subnet.availability_zone attribute");
        let RawShape::Enum { identity, .. } = availability_zone.attr_type().raw_shape() else {
            panic!("generated availability_zone must be an identity-bearing enum");
        };
        assert_eq!(identity, &expected);

        let identity = wire_identity(&expected);
        dispatch_custom_type_validation(&cache, &identity, "ap-northeast-1a")
            .expect("a valid AWS Availability Zone must pass its witness callback");
        assert!(
            dispatch_custom_type_validation(&cache, &identity, "not-an-az").is_err(),
            "an invalid AWS Availability Zone must fail witness-derived dispatch"
        );
    }

    #[test]
    fn provider_config_attribute_types_declares_account_guard_lists() {
        // The host validates `list(string)` shape against these
        // declarations before calling `initialize`. If the declarations
        // disappear, the host silently drops the attributes and the
        // guard becomes a no-op — this test prevents that regression.
        let provider = AwsProcessProvider::new();
        let types = provider.provider_config_attribute_types();
        for attr in ["allowed_account_ids", "forbidden_account_ids"] {
            let ty = types.parts().get(attr).unwrap_or_else(|| {
                panic!("{attr} must be declared as a provider config attribute")
            });
            match ty.raw_shape() {
                RawShape::List { element_type, .. }
                    if matches!(element_type.raw_shape(), RawShape::String { .. }) => {}
                other => panic!("{attr} must be a List, was {other:?}"),
            }
        }
    }

    #[test]
    fn provider_config_attribute_types_declares_assume_role_struct() {
        // The host validates the assume_role block's shape against this
        // Struct declaration before calling `initialize`. If the
        // declaration disappears or its required field changes, the
        // host stops surfacing schema-level errors for malformed
        // assume_role blocks — this test prevents that regression
        // (aws#342).
        let provider = AwsProcessProvider::new();
        let types = provider.provider_config_attribute_types();
        let ty = types
            .parts()
            .get("assume_role")
            .expect("assume_role must be declared as a provider config attribute");
        match ty.raw_shape() {
            RawShape::Struct { name, fields, .. } => {
                assert_eq!(name, "AssumeRole");
                let role_arn = fields
                    .iter()
                    .find(|field| field.name() == "role_arn")
                    .expect("assume_role.role_arn must be declared");
                assert!(
                    role_arn.parts().declared_input_mode.is_required(),
                    "role_arn must be required"
                );
                assert!(matches!(
                    role_arn.field_type().raw_shape(),
                    RawShape::String { .. }
                ));
                for opt in ["session_name", "external_id"] {
                    let f = fields
                        .iter()
                        .find(|field| field.name() == opt)
                        .unwrap_or_else(|| panic!("assume_role.{opt} must be declared"));
                    assert!(
                        !f.parts().declared_input_mode.is_required(),
                        "assume_role.{opt} must be optional"
                    );
                    assert!(matches!(
                        f.field_type().raw_shape(),
                        RawShape::String { .. }
                    ));
                }
                let duration = fields
                    .iter()
                    .find(|field| field.name() == "duration")
                    .expect("assume_role.duration must be declared");
                assert!(
                    !duration.parts().declared_input_mode.is_required(),
                    "duration must be optional"
                );
                assert!(
                    matches!(duration.field_type().raw_shape(), RawShape::Duration),
                    "duration must be a Duration so DSL literals like `30min` are accepted; \
                     was {:?}",
                    duration.field_type()
                );
            }
            other => panic!("assume_role must be a Struct, was {other:?}"),
        }
    }

    fn proto_str(s: &str) -> proto::Value {
        proto::Value::String(s.to_string())
    }

    fn proto_list_str(items: &[&str]) -> proto::Value {
        proto::Value::List(items.iter().copied().map(proto_str).collect())
    }

    fn proto_map(items: &[(&str, proto::Value)]) -> proto::Value {
        let mut m = BTreeMap::new();
        for (k, v) in items {
            m.insert((*k).to_string(), v.clone());
        }
        proto::Value::Map(m)
    }

    #[test]
    fn validate_config_accepts_assume_role_in_allowed_account() {
        let provider = AwsProcessProvider::new();
        let attrs = BTreeMap::from([
            (
                "allowed_account_ids".to_string(),
                proto_list_str(&["412038850359"]),
            ),
            (
                "assume_role".to_string(),
                proto_map(&[(
                    "role_arn",
                    proto_str("arn:aws:iam::412038850359:role/delegation"),
                )]),
            ),
        ]);
        provider
            .validate_config(&attrs)
            .expect("matching allowed_account_ids must validate");
    }

    #[test]
    fn validate_config_rejects_assume_role_outside_allowed_account() {
        let provider = AwsProcessProvider::new();
        let attrs = BTreeMap::from([
            (
                "allowed_account_ids".to_string(),
                proto_list_str(&["111111111111"]),
            ),
            (
                "assume_role".to_string(),
                proto_map(&[(
                    "role_arn",
                    proto_str("arn:aws:iam::412038850359:role/delegation"),
                )]),
            ),
        ]);
        let err = provider
            .validate_config(&attrs)
            .expect_err("cross-account role outside allowed_account_ids must fail");
        let err = err.to_wire().message;
        assert!(err.contains("412038850359"), "must name target: {err}");
        assert!(err.contains("111111111111"), "must name allow list: {err}");
    }

    #[test]
    fn validate_config_no_assume_role_is_noop() {
        let provider = AwsProcessProvider::new();
        let attrs = BTreeMap::from([(
            "allowed_account_ids".to_string(),
            proto_list_str(&["412038850359"]),
        )]);
        provider
            .validate_config(&attrs)
            .expect("validate_config without assume_role must be a no-op");
    }

    #[test]
    fn validate_config_assume_role_without_allow_list_is_no_guard() {
        // Per the guardrail design: when allowed_account_ids is empty,
        // we don't know which accounts are intended, so cross-account
        // assume-role is allowed. (STS itself remains the final
        // authority.)
        let provider = AwsProcessProvider::new();
        let attrs = BTreeMap::from([(
            "assume_role".to_string(),
            proto_map(&[(
                "role_arn",
                proto_str("arn:aws:iam::412038850359:role/delegation"),
            )]),
        )]);
        provider
            .validate_config(&attrs)
            .expect("without allowed_account_ids, the guard does not fire");
    }
}
