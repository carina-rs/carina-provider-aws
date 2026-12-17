//! Shared declarations and validation for AWS provider credentials.

use aws_credential_types::Credentials;
use carina_core::schema::{AttributeType, ConfigSchemaBuilder, SecretRequirement};

use crate::AwsCredentialsSource;

const ACCESS_KEY_ID_ATTRIBUTE: &str = "access_key_id";
const SECRET_ACCESS_KEY_ATTRIBUTE: &str = "secret_access_key";
const SESSION_TOKEN_ATTRIBUTE: &str = "session_token";

/// Declare the AWS key attributes used by both AWS providers.
pub fn with_aws_credential_attributes(builder: ConfigSchemaBuilder) -> ConfigSchemaBuilder {
    [
        ACCESS_KEY_ID_ATTRIBUTE,
        SECRET_ACCESS_KEY_ATTRIBUTE,
        SESSION_TOKEN_ATTRIBUTE,
    ]
    .into_iter()
    .fold(builder, |builder, name| {
        builder.secret_attribute(name, AttributeType::string(), SecretRequirement::Optional)
    })
}

#[derive(Debug)]
enum MissingKeys {
    Both,
    Access,
    Secret,
}

/// A missing key pair, retaining only the provider name and missing variables.
#[derive(Debug)]
pub struct MissingAwsKeys {
    provider: String,
    missing: MissingKeys,
}

impl std::fmt::Display for MissingAwsKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self.missing {
            MissingKeys::Both => "AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are not set.",
            MissingKeys::Access => "AWS_ACCESS_KEY_ID is not set (AWS_SECRET_ACCESS_KEY is set).",
            MissingKeys::Secret => "AWS_SECRET_ACCESS_KEY is not set (AWS_ACCESS_KEY_ID is set).",
        };
        write!(
            f,
            "provider {}: no AWS credentials: {reason}\n\
Providers read keys only from AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and AWS_SESSION_TOKEN; a profile named in AWS_PROFILE is not used by providers, even though the S3 state backend can use it.\n\
Export the keys first, for example:\n  eval \"$(aws configure export-credentials --profile <profile> --format env)\"\n\
or run carina under `aws-vault exec <profile> --`.",
            self.provider
        )
    }
}

impl std::error::Error for MissingAwsKeys {}

impl AwsCredentialsSource {
    /// Read the declared config attributes without consulting profiles or the environment.
    /// The lookup returns plaintext strings for the shared schema's attribute names.
    /// Empty strings are treated as absent, including the optional session token.
    pub fn from_declared_keys<'a>(
        provider: &str,
        lookup: impl Fn(&str) -> Option<&'a str>,
    ) -> Result<Self, MissingAwsKeys> {
        let access = lookup(ACCESS_KEY_ID_ATTRIBUTE).filter(|value| !value.is_empty());
        let secret = lookup(SECRET_ACCESS_KEY_ATTRIBUTE).filter(|value| !value.is_empty());
        let missing = match (access, secret) {
            (Some(access), Some(secret)) => {
                return Ok(Credentials::new(
                    access,
                    secret,
                    lookup(SESSION_TOKEN_ATTRIBUTE)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned),
                    None,
                    "declared-aws-keys",
                )
                .into());
            }
            (None, None) => MissingKeys::Both,
            (None, Some(_)) => MissingKeys::Access,
            (Some(_), None) => MissingKeys::Secret,
        };
        Err(MissingAwsKeys {
            provider: provider.to_owned(),
            missing,
        })
    }
}
