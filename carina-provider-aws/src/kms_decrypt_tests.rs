use std::sync::{Arc, Mutex};

use aws_credential_types::Credentials;
use aws_credential_types::provider::SharedCredentialsProvider;
use carina_core::provider::ProviderError;
use carina_core::test_utils::provider_text::{NativeWireFixture as _, rebind_state_only};
use carina_plugin_sdk::types::Value;
use carina_provider_protocol::types::ProviderErrorKind;
use winterbaume_core::{MockAws, MockRequest, MockResponse, MockService};

use super::BoundedSdkConfig;
use crate::AwsProvider;
use crate::services::sts::assume_role::AssumeRoleConfig;

const CIPHERTEXT: &str = "Y2lwaGVydGV4dC1maXh0dXJl";
const KEY_ID: &str = "alias/decrypt-fixture";
const PLAINTEXT: &str = "plaintext-fixture";
const CANARY: &str = "KMS_DECRYPT_MESSAGE_CANARY";

struct ScopedDecrypt {
    calls: Arc<Mutex<Vec<MockRequest>>>,
    response: MockResponse,
}

impl MockService for ScopedDecrypt {
    fn service_name(&self) -> &str {
        "kms-decrypt-test"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://(kms|sts)\."]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MockResponse> + Send + '_>> {
        let response = if request.uri.contains("sts.") {
            assert!(
                request.headers["authorization"]
                    .to_str()
                    .unwrap()
                    .contains("Credential=DECLAREDKMSKEY/")
            );
            assert_eq!(request.headers["x-amz-security-token"], "declared-token");
            MockResponse::xml(
                200,
                "<AssumeRoleResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><AssumeRoleResult><Credentials><AccessKeyId>ASSUMEDDECRYPTKEY</AccessKeyId><SecretAccessKey>fake-assumed-secret</SecretAccessKey><SessionToken>fake-assumed-token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials><AssumedRoleUser><AssumedRoleId>ROLE:session</AssumedRoleId><Arn>arn:aws:sts::222222222222:assumed-role/test/session</Arn></AssumedRoleUser></AssumeRoleResult><ResponseMetadata><RequestId>sts-test</RequestId></ResponseMetadata></AssumeRoleResponse>",
            )
        } else {
            assert_eq!(request.uri, "https://kms.us-east-1.amazonaws.com/");
            assert_eq!(request.headers["x-amz-target"], "TrentService.Decrypt");
            assert!(
                request.headers["authorization"]
                    .to_str()
                    .unwrap()
                    .contains("Credential=ASSUMEDDECRYPTKEY/")
            );
            assert_eq!(
                request.headers["x-amz-security-token"],
                "fake-assumed-token"
            );
            self.response.clone()
        };
        self.calls.lock().unwrap().push(request);
        Box::pin(async move { response })
    }
}

async fn provider(response: MockResponse) -> (AwsProvider, Arc<Mutex<Vec<MockRequest>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mock = MockAws::builder()
        .with_service(ScopedDecrypt {
            calls: calls.clone(),
            response,
        })
        .build();
    let config = mock
        .sdk_config("us-east-1")
        .await
        .to_builder()
        .credentials_provider(SharedCredentialsProvider::new(Credentials::new(
            "DECLAREDKMSKEY",
            "declared-secret",
            Some("declared-token".into()),
            None,
            "declared-decrypt-test",
        )))
        .build();
    let config = BoundedSdkConfig::for_test(config).with_assume_role(AssumeRoleConfig {
        role_arn: "arn:aws:iam::222222222222:role/test".into(),
        session_name: Some("kms-decrypt-test".into()),
        external_id: None,
        duration: None,
    });
    (
        AwsProvider::from_sdk_config("us-east-1".into(), vec![], vec![], &config),
        calls,
    )
}

fn assert_safe_error(error: ProviderError, message: &str, kind: ProviderErrorKind) {
    let wire = error.to_wire();
    assert_eq!(wire.kind, kind);
    assert_eq!(wire.message, message);
    assert!(wire.cause.is_none());
    assert!(wire.code.is_none());
    assert!(wire.request_id.is_none());
    // Bind without registering any secrets: masking must not hide a leak.
    let error = rebind_state_only(error);
    let rendered = format!("{error} {error:?} {wire:?}");
    for protected in [CANARY, CIPHERTEXT, KEY_ID, PLAINTEXT] {
        assert!(!rendered.contains(protected));
    }
    assert!(std::error::Error::source(&error).is_none());
}

#[tokio::test]
async fn kms_decrypt_keeps_assumed_credentials_region_and_optional_key() {
    let response = serde_json::json!({
        "Plaintext": aws_smithy_types::base64::encode(PLAINTEXT),
    });
    let (provider, calls) = provider(MockResponse::json(200, response.to_string())).await;
    for key_id in [None, Some(KEY_ID)] {
        let mut args = vec![Value::String(CIPHERTEXT.into())];
        if let Some(key_id) = key_id {
            args.push(Value::String(key_id.into()));
        }
        let result = provider.call_function("kms.decrypt", args).await.unwrap();
        assert!(matches!(result, Value::String(value) if value == PLAINTEXT));
    }
    let calls = calls.lock().unwrap();
    let kms: Vec<_> = calls.iter().filter(|r| r.uri.contains("kms.")).collect();
    assert_eq!(kms.len(), 2);
    let first: serde_json::Value = serde_json::from_slice(&kms[0].body).unwrap();
    assert_eq!(first, serde_json::json!({"CiphertextBlob": CIPHERTEXT}));
    let second: serde_json::Value = serde_json::from_slice(&kms[1].body).unwrap();
    assert_eq!(
        second,
        serde_json::json!({"CiphertextBlob": CIPHERTEXT, "KeyId": KEY_ID})
    );
    assert_eq!(calls.iter().filter(|r| r.uri.contains("sts.")).count(), 1);
}

#[tokio::test]
async fn kms_decrypt_service_failures_discard_all_sensitive_material() {
    for (code, message, kind) in [
        (
            "AccessDeniedException",
            "kms.decrypt: KMS denied access to the key",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "AccessDenied",
            "kms.decrypt: KMS denied access to the key",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "NotFoundException",
            "kms.decrypt: KMS key not found or disabled",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "DisabledException",
            "kms.decrypt: KMS key not found or disabled",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "InvalidCiphertextException",
            "kms.decrypt: KMS request failed (other)",
            ProviderErrorKind::Internal,
        ),
        (
            "UnknownCode_CANARY",
            "kms.decrypt: KMS request failed (other)",
            ProviderErrorKind::Internal,
        ),
        (
            "UnrecognizedClientException",
            "kms.decrypt: AWS credentials are not available for KMS",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "InvalidClientTokenId",
            "kms.decrypt: AWS credentials are not available for KMS",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "ExpiredToken",
            "kms.decrypt: AWS credentials are not available for KMS",
            ProviderErrorKind::InvalidInput,
        ),
        (
            "ExpiredTokenException",
            "kms.decrypt: AWS credentials are not available for KMS",
            ProviderErrorKind::InvalidInput,
        ),
    ] {
        let body = serde_json::json!({
            "__type": code,
            "message": format!("{CANARY} {CIPHERTEXT} {KEY_ID} {PLAINTEXT} AccessDeniedException ExpiredToken NotFoundException"),
        });
        let (provider, calls) = provider(MockResponse::json(400, body.to_string())).await;
        let error = provider
            .call_function(
                "kms.decrypt",
                vec![
                    Value::String(CIPHERTEXT.into()),
                    Value::String(KEY_ID.into()),
                ],
            )
            .await
            .unwrap_err();
        assert_safe_error(error, message, kind);
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.uri.contains("kms."))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn kms_decrypt_invalid_base64_never_calls_aws() {
    let (provider, calls) = provider(MockResponse::json(200, "{}")).await;
    for ciphertext in ["invalid!base64", "-_8="] {
        let error = provider
            .call_function("kms.decrypt", vec![Value::String(ciphertext.into())])
            .await
            .unwrap_err();
        assert_safe_error(
            error,
            "kms.decrypt: ciphertext is not valid base64",
            ProviderErrorKind::InvalidInput,
        );
    }
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn kms_decrypt_invalid_utf8_and_missing_plaintext_are_safe() {
    for (response, message, kind) in [
        (
            serde_json::json!({"Plaintext": aws_smithy_types::base64::encode([0xff, 0xfe])}),
            "kms.decrypt: the decrypted value is not valid UTF-8",
            ProviderErrorKind::InvalidInput,
        ),
        (
            serde_json::json!({}),
            "kms.decrypt: KMS request failed (other)",
            ProviderErrorKind::Internal,
        ),
    ] {
        let (provider, _) = provider(MockResponse::json(200, response.to_string())).await;
        let error = provider
            .call_function("kms.decrypt", vec![Value::String(CIPHERTEXT.into())])
            .await
            .unwrap_err();
        let rendered = format!("{:?}", error.to_wire());
        for bytes in ["255", "254", "//4=", "\\xff", "\\xfe", "�"] {
            assert!(!rendered.contains(bytes));
        }
        assert_safe_error(error, message, kind);
    }
}

#[tokio::test]
async fn kms_decrypt_unknown_function_and_malformed_arguments_never_call_aws() {
    let (provider, calls) = provider(MockResponse::json(200, "{}")).await;
    let error = provider
        .call_function("kms.unknown", vec![Value::String(CIPHERTEXT.into())])
        .await
        .unwrap_err();
    assert_safe_error(
        error,
        "provider declares no function named 'kms.unknown'",
        ProviderErrorKind::InvalidInput,
    );
    for args in [
        vec![],
        vec![Value::Bool(true)],
        vec![Value::String(CIPHERTEXT.into()), Value::Bool(false)],
        vec![
            Value::String(CIPHERTEXT.into()),
            Value::String(KEY_ID.into()),
            Value::String(CANARY.into()),
        ],
    ] {
        let error = provider
            .call_function("kms.decrypt", args)
            .await
            .unwrap_err();
        assert_safe_error(
            error,
            "kms.decrypt: invalid arguments",
            ProviderErrorKind::InvalidInput,
        );
    }
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn kms_decrypt_typed_credentials_failure_is_safe_without_an_aws_request() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mock = MockAws::builder()
        .with_service(ScopedDecrypt {
            calls: calls.clone(),
            response: MockResponse::json(200, "{}"),
        })
        .build();
    let config = mock
        .sdk_config("us-east-1")
        .await
        .to_builder()
        .credentials_provider(SharedCredentialsProvider::new(
            aws_credential_types::credential_fn::provide_credentials_fn(|| async {
                Err(
                    aws_credential_types::provider::error::CredentialsError::not_loaded(format!(
                        "{CANARY} {CIPHERTEXT} {KEY_ID} {PLAINTEXT}"
                    )),
                )
            }),
        ))
        .build();
    let config = BoundedSdkConfig::for_test(config);
    let provider = AwsProvider::from_sdk_config("us-east-1".into(), vec![], vec![], &config);
    let error = provider
        .call_function("kms.decrypt", vec![Value::String(CIPHERTEXT.into())])
        .await
        .unwrap_err();
    assert_safe_error(
        error,
        "kms.decrypt: AWS credentials are not available for KMS",
        ProviderErrorKind::InvalidInput,
    );
    assert!(calls.lock().unwrap().is_empty());
}
