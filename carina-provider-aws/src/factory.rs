//! AWS Provider factory implementation

use carina_core::provider::{
    BoxFuture, CanonicalProviderConfigAttributes, InitializeOutcome, InitializeOutcomeMint,
    ProviderError, ProviderFactory, ProviderInitialization, ProviderNormalizer, ProviderResult,
    ProviderSession, ProviderValidationInputs,
};
use carina_core::schema::{
    ValidatedConfigSchema, ValidatedProviderSchemaWitness, ValidatedResourceSchema,
};

use crate::AwsProvider;
use crate::normalizer::AwsNormalizer;

/// Factory for creating and configuring the AWS Provider
pub struct AwsProviderFactory;

impl ProviderFactory for AwsProviderFactory {
    fn name(&self) -> &str {
        "aws"
    }

    fn display_name(&self) -> &str {
        "AWS provider"
    }

    fn validate_config(
        &self,
        attributes: &CanonicalProviderConfigAttributes,
        _inputs: &ProviderValidationInputs,
    ) -> ProviderResult<()> {
        // Cross-account guardrail: when `assume_role.role_arn` parses to
        // an account id that is not in `allowed_account_ids` (when that
        // list is configured), refuse the configuration. Avoids the
        // foot-gun of an assume-role silently landing in the wrong AWS
        // account (aws#342).
        use crate::services::sts::account_guard::extract_string_list;
        use crate::services::sts::assume_role::{check_cross_account, extract_assume_role};
        let assume_role = extract_assume_role(attributes.get("assume_role"))
            .map_err(ProviderError::invalid_input)?;
        if let Some(ar) = &assume_role {
            let allowed = extract_string_list(attributes.get("allowed_account_ids"));
            check_cross_account(&ar.role_arn, &allowed).map_err(ProviderError::invalid_input)?;
        }
        Ok(())
    }

    fn create_provider(
        &self,
        session: &ProviderSession,
        _initialize_outcome: InitializeOutcomeMint,
    ) -> BoxFuture<'_, ProviderResult<ProviderInitialization>> {
        // The session's binding is intentionally unused: the AWS factory does not
        // cache instances, so each call already produces an
        // independent `AwsProvider`. The host uses the binding name
        // as a cache key in `WasmProviderFactory`; for in-process
        // factories the constructed-fresh shape is enough.
        use crate::services::sts::account_guard::extract_string_list;
        use crate::services::sts::assume_role::extract_assume_role;
        let config = session.configuration();
        let attributes = config.attributes();
        let source =
            match carina_aws_types::AwsCredentialsSource::from_declared_keys("aws", |name| {
                match config
                    .wire_attributes()
                    .get(name)
                    .map(|value| value.value())
                {
                    Some(carina_provider_protocol::types::Value::String(value)) => {
                        Some(value.as_str())
                    }
                    _ => None,
                }
            }) {
                Ok(source) => source,
                Err(error) => {
                    return Box::pin(async move {
                        Err(ProviderError::invalid_input(error.to_string()))
                    });
                }
            };
        let region = carina_core::utils::extract_region_from_attrs(attributes, "ap-northeast-1");
        let allowed = extract_string_list(attributes.get("allowed_account_ids"));
        let forbidden = extract_string_list(attributes.get("forbidden_account_ids"));
        let assume_role = match extract_assume_role(attributes.get("assume_role")) {
            Ok(v) => v,
            Err(e) => {
                return Box::pin(async move {
                    Err(carina_core::provider::ProviderError::invalid_input(e))
                });
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::from_session(session);
        #[cfg(target_arch = "wasm32")]
        let diagnostics = carina_plugin_sdk::ProviderDiagnostics::guest();
        Box::pin(async move {
            let provider = AwsProvider::new_with_account_guard(
                &region,
                allowed,
                forbidden,
                assume_role,
                diagnostics,
                source,
            )
            .await;
            Ok(InitializeOutcome::unavailable().with_provider(Box::new(provider)))
        })
    }

    fn create_normalizer(
        &self,
        _session: &ProviderSession,
        _initialize_outcome: InitializeOutcomeMint,
    ) -> BoxFuture<'_, ProviderResult<Box<dyn ProviderNormalizer>>> {
        Box::pin(async { Ok(Box::new(AwsNormalizer) as Box<dyn ProviderNormalizer>) })
    }

    fn schemas(&self) -> Vec<ValidatedResourceSchema> {
        crate::schemas::all_schemas()
    }

    fn schema_witness(&self) -> ValidatedProviderSchemaWitness {
        crate::schemas::provider_schema_witness()
    }

    fn identity_attributes(&self) -> Vec<&str> {
        vec!["region"]
    }

    fn config_completions(
        &self,
    ) -> std::collections::HashMap<String, Vec<carina_core::schema::CompletionValue>> {
        std::collections::HashMap::from([(
            "region".to_string(),
            carina_aws_types::region_completions("aws"),
        )])
    }
}

/// Configuration declaration owned by the aggregate provider schema witness.
pub(crate) fn provider_config_schema() -> ValidatedConfigSchema {
    // Declared credentials are Optional secrets; other configuration is public.
    carina_aws_types::with_aws_credential_attributes(ValidatedConfigSchema::builder())
        .attribute("region", carina_aws_types::aws_region())
        .attribute(
            "allowed_account_ids",
            carina_core::schema::AttributeType::unordered_list(
                carina_core::schema::AttributeType::string(),
            ),
        )
        .attribute(
            "forbidden_account_ids",
            carina_core::schema::AttributeType::unordered_list(
                carina_core::schema::AttributeType::string(),
            ),
        )
        .attribute("assume_role", assume_role_attribute_type())
        .build()
        .expect("AWS provider config schema must be valid")
}

/// Schema for the provider-level `assume_role` block. Mirrors the
/// Terraform AWS provider's `assume_role` (MVP field set: `role_arn`,
/// `session_name`, `external_id`, `duration`). When present, the
/// provider chains an `sts:AssumeRole` call on top of the base credentials
/// from the declared key attributes (aws#342).
fn assume_role_attribute_type() -> carina_core::schema::AttributeType {
    use carina_core::schema::{AttributeType, StructField};
    AttributeType::struct_(
        "AssumeRole".to_string(),
        vec![
            StructField::required("role_arn", AttributeType::string())
                .with_description("IAM role ARN to assume.")
                .build(),
            StructField::optional("session_name", AttributeType::string())
                .with_description("STS session name to associate with the assumed-role session.")
                .build(),
            StructField::optional("external_id", AttributeType::string())
                .with_description("External ID required by the trust policy of the assumed role.")
                .build(),
            StructField::optional("duration", AttributeType::duration())
                .with_description("Assumed-role session duration (e.g., 30min, 1h, 15s).")
                .build(),
        ],
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use carina_core::resource::{ConcreteValue, Value};

    #[test]
    fn provider_config_attributes_are_public() {
        let factory = AwsProviderFactory;
        let witness = factory.schema_witness();
        let attributes = witness.config().parts();
        assert_eq!(
            attributes.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "access_key_id",
                "allowed_account_ids",
                "assume_role",
                "forbidden_account_ids",
                "region",
                "secret_access_key",
                "session_token",
            ]
        );
        for (name, attribute) in attributes {
            assert_eq!(
                attribute.secrecy(),
                match name.as_str() {
                    "access_key_id" | "secret_access_key" | "session_token" =>
                        carina_core::schema::ConfigSecrecy::Secret(
                            carina_core::schema::SecretRequirement::Optional
                        ),
                    _ => carina_core::schema::ConfigSecrecy::Public,
                },
                "unexpected secrecy for AWS provider config attribute {name}"
            );
        }
    }

    #[test]
    fn region_config_canonicalizes_api_spelling() {
        let factory = AwsProviderFactory;
        let witness = factory.schema_witness();
        let config = witness
            .config()
            .rootless_type("region")
            .expect("region provider config type");
        let region = config
            .canonicalize_state(Value::Concrete(ConcreteValue::String("us-west-2".into())))
            .into_present()
            .expect("region fixture must remain present");
        assert!(matches!(
            &region,
            Value::Concrete(ConcreteValue::CanonicalEnum(value))
                if value.api_value() == "us-west-2"
        ));
    }

    #[test]
    fn availability_zone_witness_uses_catalog_identity() {
        let identity = carina_aws_types::AwsType::AvailabilityZone.identity();
        let zone_schema = carina_core::schema::ValidatedConfigSchema::validate(BTreeMap::from([(
            "availability_zone".to_string(),
            carina_aws_types::availability_zone(),
        )]))
        .expect("availability zone schema must be valid");
        let zone = zone_schema
            .rootless_type("availability_zone")
            .expect("availability zone type")
            .canonicalize_state(Value::Concrete(ConcreteValue::String(
                "ap-northeast-1a".into(),
            )))
            .into_present()
            .expect("availability-zone fixture must remain present");
        assert!(matches!(
            &zone,
            Value::Concrete(ConcreteValue::CanonicalEnum(value))
                if value.api_value() == "ap-northeast-1a"
        ));

        let dispatch = carina_core::provider::CustomTypeDispatchTable::build(&[], &zone_schema)
            .expect("availability-zone config schema must build a dispatch table");

        dispatch
            .dispatch(&identity, "ap-northeast-1a")
            .expect("canonical API spelling should validate");
        assert!(
            dispatch.dispatch(&identity, "not-an-az").is_err(),
            "the host entry point must find the structured AZ validator"
        );
    }
}
