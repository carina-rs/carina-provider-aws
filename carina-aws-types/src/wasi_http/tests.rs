use std::{error::Error, fmt, time::Duration};

use aws_smithy_runtime_api::client::http::{
    HttpClient, HttpConnector, HttpConnectorSettings, SharedHttpConnector,
};
use aws_smithy_runtime_api::client::orchestrator::HttpRequest;
use aws_smithy_runtime_api::client::result::ConnectorError;
use aws_smithy_runtime_api::client::runtime_components::RuntimeComponentsBuilder;
use aws_smithy_types::body::SdkBody;
use carina_core::provider::ProviderPlan;
use carina_plugin_sdk::ProviderDiagnostics;
use carina_plugin_sdk::wasi_http::{NativeRequestCapture, SendPhase, TransportFailure, send_phase};
use wasi::http::types::{DnsErrorPayload, ErrorCode, FieldSizePayload, TlsAlertReceivedPayload};

use super::{
    AwsSdkParts, UnbufferedRequestBody, buffered_body, build_sdk_response, connector_error,
    send_phase_of, transport_connector_error_for_test,
};

fn connector(
    diagnostics: ProviderDiagnostics,
    settings: HttpConnectorSettings,
) -> SharedHttpConnector {
    let config = AwsSdkParts::new(diagnostics)
        .apply(aws_types::SdkConfig::builder())
        .build();
    let components = RuntimeComponentsBuilder::for_tests().build().unwrap();
    config
        .http_client()
        .unwrap()
        .http_connector(&settings, &components)
}

fn capture_success() -> NativeRequestCapture {
    NativeRequestCapture::start(Ok(http::Response::new(Vec::new())))
}

struct NeverPolledBody;

impl http_body::Body for NeverPolledBody {
    type Data = <SdkBody as http_body::Body>::Data;
    type Error = std::io::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        panic!("the adapter must never poll an unbuffered SDK body");
    }
}

#[tokio::test]
async fn unbuffered_sdk_body_is_rejected_before_send() {
    let session =
        carina_core::provider::ProviderPlan::state_only().test_session("native", None, None);
    let connector = connector(
        ProviderDiagnostics::from_session(&session),
        HttpConnectorSettings::default(),
    );
    for body in [
        SdkBody::taken(),
        SdkBody::from_body_1_x(NeverPolledBody),
        SdkBody::retryable(|| SdkBody::from_body_1_x(NeverPolledBody)),
        SdkBody::from_body_1_x(SdkBody::from("streamed payload")),
        SdkBody::retryable(|| SdkBody::from_body_1_x(SdkBody::from("streamed payload"))),
    ] {
        let capture = capture_success();
        let request = HttpRequest::try_from(
            http::Request::builder()
                .method("PUT")
                .uri("https://example.com/object")
                .body(body)
                .unwrap(),
        )
        .unwrap();

        let result = connector.call(request).await;
        assert!(capture.finish().is_empty(), "unbuffered body reached send");
        let error = result.expect_err("unbuffered SDK body must be rejected");
        assert!(error.is_user());
        assert!(!error.is_io());
        assert!(!error.is_timeout());
        assert!(
            error
                .source()
                .is_some_and(|source| source.is::<UnbufferedRequestBody>()),
            "typed unbuffered-body error must remain in the source chain"
        );
    }
}

#[tokio::test]
async fn buffered_sdk_bodies_keep_their_length_framing() {
    let session =
        carina_core::provider::ProviderPlan::state_only().test_session("native", None, None);
    let connector = connector(
        ProviderDiagnostics::from_session(&session),
        HttpConnectorSettings::default(),
    );
    for (body, expected) in [
        (SdkBody::empty(), Vec::new()),
        (SdkBody::from(Vec::new()), Vec::new()),
        (SdkBody::from("hello"), b"hello".to_vec()),
    ] {
        let capture = capture_success();
        let request = HttpRequest::try_from(
            http::Request::builder()
                .method("PUT")
                .uri("https://example.com/object")
                .header("x-test", "first")
                .header("x-test", "second")
                .body(body)
                .unwrap(),
        )
        .unwrap();

        assert_eq!(
            connector.call(request).await.unwrap().status().as_u16(),
            200
        );
        let requests = capture.finish();
        assert_eq!(requests.len(), 1);
        let request = requests.first().unwrap();
        assert_eq!(request.method(), "PUT");
        assert_eq!(request.uri(), "https://example.com/object");
        assert_eq!(
            request
                .headers()
                .iter()
                .filter(|(name, _)| name == "x-test")
                .map(|(_, value)| value.as_slice())
                .collect::<Vec<_>>(),
            [b"first".as_slice(), b"second".as_slice()]
        );
        assert_eq!(request.body(), expected);
        let lengths: Vec<_> = request
            .headers()
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .collect();
        assert_eq!(lengths.len(), 1);
        assert_eq!(lengths[0].1, expected.len().to_string().as_bytes());
        assert!(
            !request
                .headers()
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding"))
        );
    }
}

#[tokio::test]
async fn two_thousand_signed_requests_do_not_grow_the_inventory() {
    use aws_credential_types::provider::ProvideCredentials;
    use aws_sigv4::{
        http_request::{SignableBody, SignableRequest, SigningSettings, sign},
        sign::v4,
    };
    use aws_smithy_runtime_api::client::{
        http::{HttpClient, HttpConnector, HttpConnectorSettings},
        orchestrator::HttpRequest,
        runtime_components::RuntimeComponentsBuilder,
    };
    use aws_smithy_types::body::SdkBody;
    use carina_core::provider::ProviderPlan;
    use carina_plugin_sdk::ProviderDiagnostics;
    use carina_plugin_sdk::protected_material::SecretMaterial;
    use std::time::{Duration, UNIX_EPOCH};

    let session = ProviderPlan::state_only().test_session("native", None, None);
    let diagnostics = ProviderDiagnostics::from_session(&session);
    for secret in ["long-lived-access", "long-lived-key", "long-lived-session"] {
        diagnostics
            .register_secret(SecretMaterial::new(secret.into()))
            .unwrap();
    }
    let config = super::AwsSdkParts::new(diagnostics.clone())
        .apply(aws_types::SdkConfig::builder().credentials_provider(
            aws_credential_types::provider::SharedCredentialsProvider::new(
                aws_credential_types::Credentials::new(
                    "long-lived-access",
                    "long-lived-key",
                    Some("long-lived-session".into()),
                    None,
                    "example-source",
                ),
            ),
        ))
        .build();
    let components = RuntimeComponentsBuilder::for_tests().build().unwrap();
    let connector = config
        .http_client()
        .unwrap()
        .http_connector(&HttpConnectorSettings::default(), &components);
    let secret = diagnostics
        .register_secret(SecretMaterial::new("long-lived-service-secret".into()))
        .unwrap();
    let capture = capture_success();
    for index in 0..2000 {
        let mut request = http::Request::builder()
            .uri(format!(
                "https://example.com/?Action=DescribeVpcs&list-type=2&X-Amz-Signature=sig{index}"
            ))
            .body(Vec::new())
            .unwrap();
        let identity = config
            .credentials_provider()
            .unwrap()
            .provide_credentials()
            .await
            .unwrap()
            .into();
        let parameters = v4::SigningParams::builder()
            .identity(&identity)
            .region("us-east-1")
            .name("ec2")
            .time(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .settings(SigningSettings::default())
            .build()
            .unwrap()
            .into();
        let uri = request.uri().to_string();
        let signable = SignableRequest::new(
            request.method().as_str(),
            &uri,
            std::iter::empty(),
            SignableBody::Bytes(request.body()),
        )
        .unwrap();
        let (instructions, _signature) = sign(signable, &parameters).unwrap().into_parts();
        instructions.apply_to_request_http1x(&mut request);
        let request = HttpRequest::try_from(request.map(SdkBody::from)).unwrap();
        let response = connector.call(request).await.unwrap();
        assert_eq!(response.status().as_u16(), 200, "AWS request {index}");
        assert!(
            secret
                .authorize_bearer(http::Request::new(Vec::new()))
                .is_ok(),
            "service request {index}"
        );
    }
    let requests = capture.finish();
    assert_eq!(requests.len(), 2000);
    for (index, request) in requests.iter().enumerate() {
        assert_eq!(request.method(), "GET");
        assert!(
            request
                .uri()
                .ends_with(&format!("X-Amz-Signature=sig{index}"))
        );
        let authorization = request
            .headers()
            .iter()
            .find(|(name, _)| name == "authorization")
            .unwrap();
        let authorization = std::str::from_utf8(&authorization.1).unwrap();
        assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=long-lived-access/"));
        assert!(authorization.contains("Signature="));
        assert!(
            request
                .headers()
                .iter()
                .any(|(name, value)| name == "x-amz-security-token"
                    && value == b"long-lived-session")
        );
    }
    assert!(
        !session
            .guest_inventory()
            .would_exceed_secret_limit(&session.guest_inputs(), 4)
    );
    assert!(
        session
            .guest_inventory()
            .would_exceed_secret_limit(&session.guest_inputs(), 3)
    );
}

#[test]
fn every_error_code_maps_to_the_expected_connector_category_and_source() {
    let field_size = || FieldSizePayload {
        field_name: Some("x-test".to_string()),
        field_size: Some(1),
    };
    let cases = vec![
        (ErrorCode::DnsTimeout, SendPhase::NotSent),
        (
            ErrorCode::DnsError(DnsErrorPayload {
                rcode: Some("NXDOMAIN".to_string()),
                info_code: Some(3),
            }),
            SendPhase::NotSent,
        ),
        (ErrorCode::DestinationNotFound, SendPhase::NotSent),
        (ErrorCode::DestinationUnavailable, SendPhase::NotSent),
        (ErrorCode::DestinationIpProhibited, SendPhase::NotSent),
        (ErrorCode::DestinationIpUnroutable, SendPhase::NotSent),
        (ErrorCode::ConnectionRefused, SendPhase::NotSent),
        (ErrorCode::ConnectionTerminated, SendPhase::MaybeSent),
        (ErrorCode::ConnectionTimeout, SendPhase::NotSent),
        (ErrorCode::ConnectionReadTimeout, SendPhase::MaybeSent),
        (ErrorCode::ConnectionWriteTimeout, SendPhase::MaybeSent),
        (ErrorCode::ConnectionLimitReached, SendPhase::MaybeSent),
        (ErrorCode::TlsProtocolError, SendPhase::NotSent),
        (ErrorCode::TlsCertificateError, SendPhase::NotSent),
        (
            ErrorCode::TlsAlertReceived(TlsAlertReceivedPayload {
                alert_id: Some(0),
                alert_message: Some("close notify".to_string()),
            }),
            SendPhase::MaybeSent,
        ),
        (ErrorCode::HttpRequestDenied, SendPhase::NotSent),
        (ErrorCode::HttpRequestLengthRequired, SendPhase::MaybeSent),
        (
            ErrorCode::HttpRequestBodySize(Some(1)),
            SendPhase::MaybeSent,
        ),
        (ErrorCode::HttpRequestMethodInvalid, SendPhase::NotSent),
        (ErrorCode::HttpRequestUriInvalid, SendPhase::NotSent),
        (ErrorCode::HttpRequestUriTooLong, SendPhase::NotSent),
        (
            ErrorCode::HttpRequestHeaderSectionSize(Some(1)),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpRequestHeaderSize(Some(field_size())),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpRequestTrailerSectionSize(Some(1)),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpRequestTrailerSize(field_size()),
            SendPhase::MaybeSent,
        ),
        (ErrorCode::HttpResponseIncomplete, SendPhase::MaybeSent),
        (
            ErrorCode::HttpResponseHeaderSectionSize(Some(1)),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpResponseHeaderSize(field_size()),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpResponseBodySize(Some(1)),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpResponseTrailerSectionSize(Some(1)),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpResponseTrailerSize(field_size()),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpResponseTransferCoding(Some("chunked".to_string())),
            SendPhase::MaybeSent,
        ),
        (
            ErrorCode::HttpResponseContentCoding(Some("gzip".to_string())),
            SendPhase::MaybeSent,
        ),
        (ErrorCode::HttpResponseTimeout, SendPhase::MaybeSent),
        (ErrorCode::HttpUpgradeFailed, SendPhase::MaybeSent),
        (ErrorCode::HttpProtocolError, SendPhase::MaybeSent),
        (ErrorCode::LoopDetected, SendPhase::MaybeSent),
        (ErrorCode::ConfigurationError, SendPhase::MaybeSent),
        (
            ErrorCode::InternalError(Some("test".to_string())),
            SendPhase::MaybeSent,
        ),
    ];

    for (code, expected_phase) in cases {
        let expected_code = format!("{code:?}");
        assert_eq!(send_phase(&code), expected_phase, "{expected_code}");
        // The SDK owns error-code retention; its public fixture supplies a phase.
        let error = connector_error(TransportFailure::for_test(send_phase(&code)));

        match expected_phase {
            SendPhase::NotSent => assert!(error.is_io(), "{expected_code}"),
            SendPhase::MaybeSent => {
                assert!(error.is_other(), "{expected_code}");
                assert!(!error.is_timeout(), "{expected_code}");
                assert!(!error.is_io(), "{expected_code}");
            }
        }

        let failure = error
            .source()
            .and_then(|source| source.downcast_ref::<TransportFailure>())
            .expect("connector source must retain the transport failure");
        assert_eq!(failure.phase(), expected_phase, "{expected_code}");
        assert!(
            failure.code().is_none(),
            "the phase-only fixture has no code"
        );
        assert!(!error.is_user(), "{expected_code}");
        assert!(!error.is_timeout(), "{expected_code}");
        assert!(error.as_other().is_none(), "{expected_code}");
        assert_eq!(
            send_phase_of(&error),
            Some(expected_phase),
            "{expected_code}"
        );
    }
}

#[derive(Debug)]
struct WrappedTransportFailure(TransportFailure);

impl fmt::Display for WrappedTransportFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("wrapped transport failure")
    }
}

impl Error for WrappedTransportFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn send_phase_of_accepts_direct_transport_failures_and_rejects_wrapped_or_foreign_sources() {
    let not_sent = connector_error(TransportFailure::for_test(SendPhase::NotSent));
    assert_eq!(send_phase_of(&not_sent), Some(SendPhase::NotSent));

    let maybe_sent = connector_error(TransportFailure::for_test(SendPhase::MaybeSent));
    assert_eq!(send_phase_of(&maybe_sent), Some(SendPhase::MaybeSent));

    let wrapped_not_sent = ConnectorError::io(Box::new(WrappedTransportFailure(
        TransportFailure::for_test(SendPhase::NotSent),
    )));
    assert_eq!(send_phase_of(&wrapped_not_sent), None);

    let foreign = ConnectorError::other(
        Box::new(std::io::Error::other("foreign connector error")),
        None,
    );
    assert_eq!(send_phase_of(&foreign), None);
}

#[test]
fn transport_connector_error_for_test_preserves_send_phase() {
    for phase in [SendPhase::NotSent, SendPhase::MaybeSent] {
        let error = transport_connector_error_for_test(phase);
        assert_eq!(send_phase_of(&error), Some(phase));
    }
}

#[test]
fn sdk_body_empty_is_empty() {
    let body = SdkBody::empty();
    assert!(buffered_body(&body).unwrap().is_empty());
    assert_eq!(body.bytes(), Some(&b""[..]));
}

#[test]
fn sdk_body_non_empty_is_sized() {
    let body = SdkBody::from("hello");
    assert_eq!(buffered_body(&body).unwrap(), b"hello");
    assert_eq!(body.bytes(), Some(&b"hello"[..]));
}

#[tokio::test]
async fn apply_installs_http_client_and_preserves_provider_credentials() {
    use aws_credential_types::{
        Credentials,
        provider::{ProvideCredentials, SharedCredentialsProvider},
    };
    use aws_smithy_runtime_api::client::http::http_client_fn;
    use aws_smithy_types::{retry::RetryConfig, timeout::TimeoutConfig};
    use aws_types::{SdkConfig, region::Region};

    let session = ProviderPlan::state_only().test_session("aws", None, None);
    let builder = SdkConfig::builder()
        .region(Region::new("us-west-2"))
        .http_client(http_client_fn(|_, _| {
            panic!("original HTTP client was not replaced")
        }))
        .retry_config(RetryConfig::standard().with_max_attempts(7))
        .timeout_config(
            TimeoutConfig::builder()
                .operation_timeout(Duration::from_secs(42))
                .build(),
        )
        .credentials_provider(SharedCredentialsProvider::new(Credentials::new(
            "unregistered-access",
            "unregistered-secret",
            Some("unregistered-token".into()),
            None,
            "previous-builder-provider",
        )));
    let config = AwsSdkParts::new(ProviderDiagnostics::from_session(&session))
        .apply(builder.build().into_builder())
        .build();
    let credentials = config
        .credentials_provider()
        .unwrap()
        .provide_credentials()
        .await
        .unwrap();
    assert_eq!(credentials.access_key_id(), "unregistered-access");
    assert_eq!(credentials.secret_access_key(), "unregistered-secret");
    assert_eq!(credentials.session_token(), Some("unregistered-token"));
    assert_eq!(config.region().unwrap().as_ref(), "us-west-2");
    assert_eq!(config.retry_config().unwrap().max_attempts(), 7);
    assert_eq!(
        config.timeout_config().unwrap().operation_timeout(),
        Some(Duration::from_secs(42))
    );
    assert!(config.http_client().is_some());

    let components = RuntimeComponentsBuilder::for_tests().build().unwrap();
    let connector = config
        .http_client()
        .unwrap()
        .http_connector(&HttpConnectorSettings::default(), &components);
    let capture = capture_success();
    let request = HttpRequest::try_from(
        http::Request::builder()
            .uri("https://example.com/")
            .body(SdkBody::empty())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        connector.call(request).await.unwrap().status().as_u16(),
        200
    );
    assert_eq!(capture.finish().len(), 1);
}

#[tokio::test]
async fn connector_settings_map_connect_and_read_timeouts() {
    let session = ProviderPlan::state_only().test_session("native", None, None);
    for (connect, read) in [
        (None, None),
        (Some(Duration::from_secs(3)), None),
        (None, Some(Duration::from_secs(7))),
        (Some(Duration::from_secs(3)), Some(Duration::from_secs(7))),
    ] {
        let mut settings = HttpConnectorSettings::builder();
        settings.set_connect_timeout(connect).set_read_timeout(read);
        let connector = connector(
            ProviderDiagnostics::from_session(&session),
            settings.build(),
        );
        let capture = capture_success();
        let request = HttpRequest::try_from(
            http::Request::builder()
                .uri("https://example.com/")
                .body(SdkBody::empty())
                .unwrap(),
        )
        .unwrap();
        connector.call(request).await.unwrap();
        let requests = capture.finish();
        assert_eq!(requests.len(), 1);
        let timeouts = requests[0].timeouts();
        assert_eq!(timeouts.connect, connect);
        assert_eq!(timeouts.first_byte, read);
        assert_eq!(timeouts.between_bytes, read);
    }
}

#[tokio::test]
async fn captured_transport_failures_keep_their_category_and_direct_source() {
    let session = ProviderPlan::state_only().test_session("native", None, None);
    let connector = connector(
        ProviderDiagnostics::from_session(&session),
        HttpConnectorSettings::default(),
    );
    for phase in [SendPhase::NotSent, SendPhase::MaybeSent] {
        let capture = NativeRequestCapture::start(Err(TransportFailure::for_test(phase)));
        let request = HttpRequest::try_from(
            http::Request::builder()
                .uri("https://example.com/")
                .body(SdkBody::empty())
                .unwrap(),
        )
        .unwrap();
        let error = connector.call(request).await.unwrap_err();
        assert_eq!(capture.finish().len(), 1);
        assert_eq!(error.is_io(), phase == SendPhase::NotSent);
        assert_eq!(error.is_other(), phase == SendPhase::MaybeSent);
        assert!(!error.is_timeout());
        assert!(!error.is_user());
        assert!(error.as_other().is_none());
        let failure = error
            .source()
            .unwrap()
            .downcast_ref::<TransportFailure>()
            .unwrap();
        assert_eq!(failure.phase(), phase);
        assert_eq!(send_phase_of(&error), Some(phase));
    }
}

#[tokio::test]
async fn response_conversion_preserves_status_headers_and_body() {
    let session = ProviderPlan::state_only().test_session("native", None, None);
    let connector = connector(
        ProviderDiagnostics::from_session(&session),
        HttpConnectorSettings::default(),
    );
    for status in [200, 413] {
        let capture = NativeRequestCapture::start(Ok(http::Response::builder()
            .status(status)
            .header("x-test", "first")
            .header("x-test", "second")
            .body(b"response".to_vec())
            .unwrap()));
        let request = HttpRequest::try_from(
            http::Request::builder()
                .uri("https://example.com/")
                .body(SdkBody::empty())
                .unwrap(),
        )
        .unwrap();
        let response = connector.call(request).await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(
            response.headers().get_all("x-test").collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(response.body().bytes(), Some(&b"response"[..]));
        assert_eq!(capture.finish().len(), 1);
    }
}

#[test]
fn response_conversion_errors_are_other() {
    let response = http::Response::builder()
        .header("x-test", http::HeaderValue::from_bytes(&[0xff]).unwrap())
        .body(Vec::new())
        .unwrap();
    let error = build_sdk_response(response).unwrap_err();
    assert!(error.is_other());
    assert!(!error.is_io());
    assert!(!error.is_user());
    assert!(!error.is_timeout());
    assert_eq!(send_phase_of(&error), None);
    assert!(
        error
            .source()
            .unwrap()
            .to_string()
            .starts_with("Failed to append response header:")
    );
}
