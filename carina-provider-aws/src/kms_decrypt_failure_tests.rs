use std::error::Error;

use aws_credential_types::provider::error::CredentialsError;
use aws_smithy_runtime_api::client::result::{ConnectorError, SdkError};
use carina_aws_types::sdk::kms::{self, operation::decrypt::DecryptError};

use super::{KmsDecryptFailure, classify_kms_decrypt_error, classify_kms_decrypt_service_error};

const SDK_MESSAGE: &str = "SDK_MESSAGE_CANARY AccessDeniedException ExpiredToken NotFoundException";

fn assert_classified(failure: KmsDecryptFailure, expected: KmsDecryptFailure) {
    assert_eq!(failure, expected);
    assert!(failure.source().is_none());
    assert!(!format!("{failure} {failure:?}").contains("CANARY"));
}

#[test]
fn kms_decrypt_modeled_failures_use_typed_kinds() {
    macro_rules! modeled {
        ($variant:ident) => {
            DecryptError::$variant(
                kms::types::error::$variant::builder()
                    .message(SDK_MESSAGE)
                    .build(),
            )
        };
    }
    for error in [modeled!(NotFoundException), modeled!(DisabledException)] {
        assert_classified(
            classify_kms_decrypt_service_error(&error),
            KmsDecryptFailure::KeyNotFoundOrDisabled,
        );
    }
    for error in [
        modeled!(IncorrectKeyException),
        modeled!(InvalidCiphertextException),
        modeled!(InvalidGrantTokenException),
        modeled!(InvalidKeyUsageException),
        modeled!(KeyUnavailableException),
        modeled!(KmsInvalidStateException),
        modeled!(KmsInternalException),
        modeled!(DependencyTimeoutException),
        modeled!(DryRunOperationException),
    ] {
        assert_classified(
            classify_kms_decrypt_service_error(&error),
            KmsDecryptFailure::Other,
        );
    }
}

#[test]
fn kms_decrypt_credentials_are_detected_anywhere_in_sdk_sources() {
    #[derive(Debug, thiserror::Error)]
    #[error("CREDENTIAL_CONTEXT_CANARY")]
    struct Context(#[source] CredentialsError);

    fn credential_errors() -> [CredentialsError; 6] {
        [
            CredentialsError::not_loaded(SDK_MESSAGE),
            CredentialsError::not_loaded_no_source(),
            CredentialsError::invalid_configuration(SDK_MESSAGE),
            CredentialsError::provider_error(SDK_MESSAGE),
            CredentialsError::provider_timed_out(std::time::Duration::from_secs(1)),
            CredentialsError::unhandled(SDK_MESSAGE),
        ]
    }
    for error in credential_errors() {
        let error = SdkError::<DecryptError, ()>::construction_failure(Context(error));
        assert_classified(
            classify_kms_decrypt_error(&error),
            KmsDecryptFailure::CredentialsUnavailable,
        );
    }
    for error in credential_errors() {
        let error = SdkError::<DecryptError, ()>::dispatch_failure(ConnectorError::other(
            Box::new(Context(error)),
            None,
        ));
        assert_classified(
            classify_kms_decrypt_error(&error),
            KmsDecryptFailure::CredentialsUnavailable,
        );
    }
}

#[test]
fn kms_decrypt_noncredential_sdk_failures_ignore_misleading_text() {
    for error in [
        SdkError::<DecryptError, ()>::construction_failure(SDK_MESSAGE),
        SdkError::timeout_error(SDK_MESSAGE),
        SdkError::dispatch_failure(ConnectorError::io(SDK_MESSAGE.into())),
        SdkError::response_error(SDK_MESSAGE, ()),
    ] {
        assert_classified(classify_kms_decrypt_error(&error), KmsDecryptFailure::Other);
    }
}

#[test]
fn kms_decrypt_classification_never_formats_sdk_causes() {
    struct Unformattable;
    impl std::fmt::Debug for Unformattable {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            panic!("SDK Debug must never be invoked")
        }
    }
    impl std::fmt::Display for Unformattable {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            panic!("SDK Display must never be invoked")
        }
    }
    impl Error for Unformattable {}

    let service = DecryptError::unhandled(Unformattable);
    assert_classified(
        classify_kms_decrypt_service_error(&service),
        KmsDecryptFailure::Other,
    );
    assert_classified(
        classify_kms_decrypt_error(&SdkError::service_error(service, ())),
        KmsDecryptFailure::Other,
    );
    let error = SdkError::<DecryptError, ()>::construction_failure(Unformattable);
    assert_classified(classify_kms_decrypt_error(&error), KmsDecryptFailure::Other);
    let error = SdkError::<DecryptError, ()>::construction_failure(
        CredentialsError::provider_error(Unformattable),
    );
    assert_classified(
        classify_kms_decrypt_error(&error),
        KmsDecryptFailure::CredentialsUnavailable,
    );
}
