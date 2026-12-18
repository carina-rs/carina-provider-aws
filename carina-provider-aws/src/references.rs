//! KMS reference batching and secret decryption for the initialized provider instance.

use std::error::Error;

use crate::{AwsProvider, BoundedSdkConfig};
use aws_credential_types::provider::error::CredentialsError;
use aws_smithy_runtime_api::client::result::SdkError;
use carina_aws_types::Idempotency;
use carina_aws_types::kms_reference::{
    DescribeKeyClient, DescribeKeyFailure, describe_key_failure,
};
use carina_aws_types::sdk::kms;
use carina_aws_types::sdk::kms::operation::decrypt::DecryptError as KmsDecryptError;
use carina_core::provider::BoxFuture;
use carina_plugin_sdk::types::{ProviderError, Value};
use carina_provider_protocol::types::ReferenceRequest;

const PROVIDER_NAME: &str = "aws";

/// Discard decoder and SDK causes; only fixed failure reasons may escape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum KmsDecryptFailure {
    #[error("kms.decrypt: AWS credentials are not available for KMS")]
    CredentialsUnavailable,
    #[error("kms.decrypt: KMS denied access to the key")]
    AccessDenied,
    #[error("kms.decrypt: KMS key not found or disabled")]
    KeyNotFoundOrDisabled,
    #[error("kms.decrypt: ciphertext is not valid base64")]
    InvalidBase64,
    #[error("kms.decrypt: the decrypted value is not valid UTF-8")]
    InvalidUtf8,
    #[error("kms.decrypt: KMS request failed (other)")]
    Other,
}

impl KmsDecryptFailure {
    fn into_provider_error(self) -> ProviderError {
        match self {
            Self::Other => ProviderError::internal(self.to_string()),
            _ => ProviderError::invalid_input(self.to_string()),
        }
    }
}

fn classify_kms_decrypt_error<R: std::fmt::Debug + 'static>(
    error: &SdkError<KmsDecryptError, R>,
) -> KmsDecryptFailure {
    let mut cause: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(current) = cause {
        if current.is::<CredentialsError>() {
            return KmsDecryptFailure::CredentialsUnavailable;
        }
        cause = current.source();
    }
    match error {
        SdkError::ServiceError(context) => classify_kms_decrypt_service_error(context.err()),
        _ => KmsDecryptFailure::Other,
    }
}

fn classify_kms_decrypt_service_error(error: &KmsDecryptError) -> KmsDecryptFailure {
    match error {
        KmsDecryptError::NotFoundException(_) | KmsDecryptError::DisabledException(_) => {
            KmsDecryptFailure::KeyNotFoundOrDisabled
        }
        KmsDecryptError::IncorrectKeyException(_)
        | KmsDecryptError::InvalidCiphertextException(_)
        | KmsDecryptError::InvalidGrantTokenException(_)
        | KmsDecryptError::InvalidKeyUsageException(_)
        | KmsDecryptError::KeyUnavailableException(_)
        | KmsDecryptError::KmsInvalidStateException(_)
        | KmsDecryptError::KmsInternalException(_)
        | KmsDecryptError::DependencyTimeoutException(_)
        | KmsDecryptError::DryRunOperationException(_) => KmsDecryptFailure::Other,
        // Authentication and access failures are unmodeled for this operation.
        // Classify future SDK variants by service code, never by message text.
        // Fallback codes ported unchanged from carina's former host-side classifier
        // (carina-cli/src/kms.rs, removed in carina#4790); not measured against AWS in this change.
        _ => match error.meta().code() {
            Some(
                "UnrecognizedClientException"
                | "InvalidClientTokenId"
                | "ExpiredToken"
                | "ExpiredTokenException",
            ) => KmsDecryptFailure::CredentialsUnavailable,
            Some("AccessDeniedException" | "AccessDenied") => KmsDecryptFailure::AccessDenied,
            _ => KmsDecryptFailure::Other,
        },
    }
}

/// Bounded, guarded KMS client wrapper. Regional clients retain the instance's
/// credentials provider, including its assumed-role session and refresh path.
pub(crate) struct KmsClient {
    config: BoundedSdkConfig,
}

impl KmsClient {
    pub(crate) fn from_bounded_config(config: &BoundedSdkConfig) -> Self {
        Self {
            config: config.clone(),
        }
    }

    fn client_in_region(&self, region: &str) -> kms::KmsClient {
        Self::from_bounded_config(&self.config.in_region(region)).guarded_client()
    }

    pub(crate) fn guarded_client(&self) -> kms::KmsClient {
        kms::KmsClient::new(self.config.sdk_config(), |operation| {
            // Decrypt changes no state. DescribeKey may initialize a managed key;
            // repeating either operation is safe.
            if matches!(operation, "DescribeKey" | "Decrypt") {
                Idempotency::ReadOnly
            } else {
                Idempotency::NotIdempotent
            }
        })
    }

    async fn decrypt(
        &self,
        ciphertext: &str,
        key_id: Option<&str>,
    ) -> Result<String, KmsDecryptFailure> {
        let ciphertext = aws_smithy_types::base64::decode(ciphertext)
            .map_err(|_| KmsDecryptFailure::InvalidBase64)?;
        let client = self.guarded_client();
        let mut request = client
            .inner()
            .decrypt()
            .ciphertext_blob(kms::primitives::Blob::new(ciphertext));
        if let Some(key_id) = key_id {
            request = request.key_id(key_id);
        }
        let response = request
            .send()
            .await
            .map_err(|error| classify_kms_decrypt_error(&error))?;
        let plaintext = response.plaintext().ok_or(KmsDecryptFailure::Other)?;
        String::from_utf8(plaintext.as_ref().to_vec()).map_err(|_| KmsDecryptFailure::InvalidUtf8)
    }
}

impl DescribeKeyClient for KmsClient {
    fn describe_key<'a>(
        &'a self,
        region: &'a str,
        raw: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, DescribeKeyFailure>> {
        Box::pin(async move {
            let output = self
                .client_in_region(region)
                .inner()
                .describe_key()
                .key_id(raw)
                .send()
                .await
                .map_err(describe_key_failure)?;
            Ok(output
                .key_metadata()
                .and_then(|metadata| metadata.arn())
                .map(str::to_owned))
        })
    }
}

impl AwsProvider {
    /// Call a secret function using this initialized instance's credentials and region.
    pub async fn call_function(
        &self,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, ProviderError> {
        if name != "kms.decrypt" {
            return Err(ProviderError::invalid_input(format!(
                "provider declares no function named '{name}'"
            )));
        }
        let (ciphertext, key_id) = match args.as_slice() {
            [Value::String(ciphertext)] => (ciphertext.as_str(), None),
            [Value::String(ciphertext), Value::String(key_id)] => {
                (ciphertext.as_str(), Some(key_id.as_str()))
            }
            _ => {
                return Err(ProviderError::invalid_input(
                    "kms.decrypt: invalid arguments",
                ));
            }
        };
        self.kms_client
            .decrypt(ciphertext, key_id)
            .await
            .map(Value::String)
            .map_err(KmsDecryptFailure::into_provider_error)
    }

    /// Resolve guest requests without flattening errors before SDK encoding.
    pub async fn resolve_guest_references(
        &self,
        requests: Vec<ReferenceRequest>,
    ) -> Vec<
        Result<
            carina_plugin_sdk::types::ReferenceOutcome,
            carina_plugin_sdk::types::ReferenceError,
        >,
    > {
        carina_aws_types::kms_reference::resolve_guest_reference_batch(
            &self.kms_client,
            PROVIDER_NAME,
            &self.region,
            requests,
        )
        .await
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "kms_decrypt_failure_tests.rs"]
mod kms_decrypt_failure_tests;
