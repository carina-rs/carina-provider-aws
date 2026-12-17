use aws_credential_types::provider::ProvideCredentials;
use carina_aws_types::{
    AwsCredentialsSource, AwsSdkConfig, MissingAwsKeys, with_aws_credential_attributes,
};
use carina_core::provider::ProviderValidationInputs;
use carina_core::schema::{ConfigSecrecy, SecretRequirement, ValidatedConfigSchema};
use carina_plugin_sdk::ProviderDiagnostics;

fn declared_keys(
    provider: &str,
    access: Option<&str>,
    secret: Option<&str>,
    token: Option<&str>,
) -> Result<AwsCredentialsSource, MissingAwsKeys> {
    let attrs = std::collections::BTreeMap::from([
        ("access_key_id", access),
        ("secret_access_key", secret),
        ("session_token", token),
    ]);
    AwsCredentialsSource::from_declared_keys(provider, |name| attrs.get(name).copied().flatten())
}

fn assert_missing(access: Option<&str>, secret: Option<&str>, token: Option<&str>, reason: &str) {
    let error = declared_keys("aws", access, secret, token).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "provider aws: no AWS credentials: {reason}\n\
Providers read keys only from AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and AWS_SESSION_TOKEN; a profile named in AWS_PROFILE is not used by providers, even though the S3 state backend can use it.\n\
Export the keys first, for example:\n  eval \"$(aws configure export-credentials --profile <profile> --format env)\"\n\
or run carina under `aws-vault exec <profile> --`."
        )
    );
    for value in [access, secret, token]
        .into_iter()
        .flatten()
        .filter(|v| !v.is_empty())
    {
        assert!(!error.to_string().contains(value));
        assert!(!format!("{error:?}").contains(value));
    }
    let _: &dyn std::error::Error = &error;
}

#[test]
fn missing_declared_keys_reports_both_variables() {
    assert_missing(
        None,
        None,
        None,
        "AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are not set.",
    );
}

#[test]
fn missing_declared_secret_reports_present_access_variable_without_value() {
    assert_missing(
        Some("private-access-fixture"),
        None,
        None,
        "AWS_SECRET_ACCESS_KEY is not set (AWS_ACCESS_KEY_ID is set).",
    );
}

#[test]
fn missing_declared_access_reports_present_secret_variable_without_value() {
    assert_missing(
        None,
        Some("private-secret-fixture"),
        None,
        "AWS_ACCESS_KEY_ID is not set (AWS_SECRET_ACCESS_KEY is set).",
    );
}

#[test]
fn declared_session_token_alone_reports_both_keys_missing() {
    assert_missing(
        None,
        None,
        Some("private-token-fixture"),
        "AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are not set.",
    );
}

#[test]
fn empty_declared_keys_are_missing() {
    assert_missing(
        Some(""),
        Some(""),
        Some(""),
        "AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are not set.",
    );
    assert_missing(
        Some("private-access-fixture"),
        Some(""),
        None,
        "AWS_SECRET_ACCESS_KEY is not set (AWS_ACCESS_KEY_ID is set).",
    );
    assert_missing(
        Some(""),
        Some("private-secret-fixture"),
        None,
        "AWS_ACCESS_KEY_ID is not set (AWS_SECRET_ACCESS_KEY is set).",
    );
}

#[test]
fn missing_declared_keys_names_the_provider() {
    let error = declared_keys("awscc", None, None, None).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("provider awscc: no AWS credentials:")
    );
}

#[tokio::test]
async fn declared_session_token_is_optional_and_debug_is_opaque() {
    let inputs = ProviderValidationInputs::for_schema("aws");
    for token in [None, Some(""), Some("private-token-fixture")] {
        let source = declared_keys(
            "aws",
            Some("private-access-fixture"),
            Some("private-secret-fixture"),
            token,
        )
        .unwrap();
        let source_debug = format!("{source:?}");
        let config = AwsSdkConfig::from_source(
            aws_types::SdkConfig::builder().build(),
            source,
            ProviderDiagnostics::for_validation(&inputs),
        );
        for debug in [
            source_debug,
            format!("{config:?}"),
            format!("{:?}", config.sdk_config().credentials_provider()),
        ] {
            for value in [
                "private-access-fixture",
                "private-secret-fixture",
                "private-token-fixture",
            ] {
                assert!(!debug.contains(value));
            }
        }
        let credentials = config
            .sdk_config()
            .credentials_provider()
            .unwrap()
            .provide_credentials()
            .await
            .unwrap();
        assert_eq!(credentials.access_key_id(), "private-access-fixture");
        assert_eq!(credentials.secret_access_key(), "private-secret-fixture");
        assert_eq!(credentials.session_token(), token.filter(|v| !v.is_empty()));
    }
}

#[test]
fn declared_key_attributes_are_optional_secrets_without_service_features() {
    let schema = with_aws_credential_attributes(ValidatedConfigSchema::builder())
        .build()
        .unwrap();
    assert_eq!(schema.parts().len(), 3);
    for name in ["access_key_id", "secret_access_key", "session_token"] {
        assert_eq!(
            schema.parts()[name].secrecy(),
            ConfigSecrecy::Secret(SecretRequirement::Optional)
        );
    }
}
