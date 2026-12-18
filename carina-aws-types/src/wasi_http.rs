//! Guest-side AWS SDK adapter for the plugin SDK's shared WASI HTTP transport.
//!
//! [`AwsSdkParts`] installs only the HTTP client. Credential registration belongs
//! to [`crate::AwsSdkConfig`]. Fully buffered requests use
//! [`carina_plugin_sdk::wasi_http::send_unregistered`], which owns framing,
//! chunking, timeouts and the completed HTTP diagnostic event. Streaming and
//! already-taken SDK bodies are rejected before entering that transport.
//!
//! Like send-phase classification, this module is compiled for WASM, unit tests
//! and `test-utils` builds. Native tests use the SDK's request-capture hook;
//! native capture does not emit HTTP diagnostics.

use std::fmt;

use aws_smithy_runtime_api::client::http::{
    HttpClient, HttpConnector, HttpConnectorFuture, HttpConnectorSettings, SharedHttpClient,
    SharedHttpConnector,
};
use aws_smithy_runtime_api::client::orchestrator::HttpRequest;
use aws_smithy_runtime_api::client::result::ConnectorError;
use aws_smithy_runtime_api::client::runtime_components::RuntimeComponents;
use aws_smithy_runtime_api::http::{Response, StatusCode};
use aws_smithy_types::body::SdkBody;
use carina_plugin_sdk::ProviderDiagnostics;
use carina_plugin_sdk::wasi_http::{
    RequestTimeouts, SendPhase, TransportFailure, send_unregistered,
};

/// Install the WASI HTTP client, preserving the provider's other configuration.
/// Providers configure and register their own credentials separately.
///
/// ```compile_fail,E0616
/// use carina_aws_types::wasi_http::AwsSdkParts;
/// use aws_smithy_runtime_api::client::http::SharedHttpClient;
/// fn extract_client(parts: AwsSdkParts) -> SharedHttpClient { parts.http_client }
/// ```
///
/// ```
/// use carina_core::provider::ProviderValidationInputs;
/// use carina_plugin_sdk::ProviderDiagnostics;
/// use carina_aws_types::wasi_http::AwsSdkParts;
/// let inputs = ProviderValidationInputs::for_schema("example");
/// let config = AwsSdkParts::new(ProviderDiagnostics::for_validation(&inputs))
///     .apply(Default::default()).build();
/// assert!(config.http_client().is_some());
/// assert!(config.credentials_provider().is_none());
/// ```
pub struct AwsSdkParts {
    http_client: SharedHttpClient,
}

impl AwsSdkParts {
    pub fn new(diagnostics: ProviderDiagnostics) -> Self {
        Self {
            http_client: SharedHttpClient::new(WasiHttpClient { diagnostics }),
        }
    }

    /// Replace only the HTTP client on this builder.
    pub fn apply(self, builder: aws_types::sdk_config::Builder) -> aws_types::sdk_config::Builder {
        builder.http_client(self.http_client)
    }
}

#[derive(Clone)]
struct WasiHttpClient {
    diagnostics: ProviderDiagnostics,
}

impl fmt::Debug for WasiHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasiHttpClient").finish()
    }
}

impl HttpClient for WasiHttpClient {
    fn http_connector(
        &self,
        settings: &HttpConnectorSettings,
        _components: &RuntimeComponents,
    ) -> SharedHttpConnector {
        SharedHttpConnector::new(WasiHttpConnector {
            diagnostics: self.diagnostics.clone(),
            timeouts: RequestTimeouts {
                connect: settings.connect_timeout(),
                first_byte: settings.read_timeout(),
                between_bytes: settings.read_timeout(),
            },
        })
    }
}

#[derive(Clone)]
struct WasiHttpConnector {
    diagnostics: ProviderDiagnostics,
    timeouts: RequestTimeouts,
}

impl fmt::Debug for WasiHttpConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasiHttpConnector")
            .field("timeouts", &self.timeouts)
            .finish()
    }
}

impl HttpConnector for WasiHttpConnector {
    fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
        HttpConnectorFuture::ready(make_request(request, self.timeouts, &self.diagnostics))
    }
}

/// The AWS SDK body's bytes are not in memory (streaming or already taken).
///
/// The synchronous WASI HTTP transport cannot send these bodies. This error
/// carries no request or payload contents.
#[derive(Debug)]
pub struct UnbufferedRequestBody;

impl fmt::Display for UnbufferedRequestBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "AWS SDK request body bytes are not in memory (streaming or already taken); \
             the WASI HTTP transport requires a fully buffered body",
        )
    }
}

impl std::error::Error for UnbufferedRequestBody {}

fn buffered_body(body: &SdkBody) -> Result<Vec<u8>, UnbufferedRequestBody> {
    Ok(body.bytes().ok_or(UnbufferedRequestBody)?.to_vec())
}

fn make_request(
    request: HttpRequest,
    timeouts: RequestTimeouts,
    diagnostics: &ProviderDiagnostics,
) -> Result<Response<SdkBody>, ConnectorError> {
    // Inspect only in-memory bytes; never take or poll an SDK body. Rejection
    // happens before the shared transport can send or emit an HTTP event.
    let body =
        buffered_body(request.body()).map_err(|error| ConnectorError::user(Box::new(error)))?;
    // SDK-built requests cannot fail this conversion: smithy's HttpRequest
    // already holds a parsed URI and valid header names and values. Any failure
    // becomes a user ConnectorError without a send phase; callers treat it as
    // MaybeSent and never resend the request.
    let mut builder = http::Request::builder()
        .method(request.method())
        .uri(request.uri().to_string());
    for (name, value) in request.headers().iter() {
        builder = builder.header(name, value);
    }
    let request = builder
        .body(body)
        .map_err(|error| ConnectorError::user(Box::new(error)))?;
    let response = send_unregistered(diagnostics, request, timeouts).map_err(connector_error)?;
    build_sdk_response(response)
}

fn build_sdk_response(
    response: http::Response<Vec<u8>>,
) -> Result<Response<SdkBody>, ConnectorError> {
    // Building the SDK response from a valid http::Response cannot fail in practice.
    let (parts, body) = response.into_parts();
    let status = StatusCode::try_from(parts.status.as_u16()).map_err(|error| {
        ConnectorError::other(
            format!("Failed to convert response status: {error}").into(),
            None,
        )
    })?;
    let mut response = Response::new(status, SdkBody::from(body));
    for (name, value) in &parts.headers {
        response
            .headers_mut()
            .try_append(name.clone(), value.clone())
            .map_err(|error| {
                ConnectorError::other(
                    format!("Failed to append response header: {error}").into(),
                    None,
                )
            })?;
    }
    Ok(response)
}

fn connector_error(error: TransportFailure) -> ConnectorError {
    match error.phase() {
        SendPhase::NotSent => ConnectorError::io(Box::new(error)),
        SendPhase::MaybeSent => ConnectorError::other(Box::new(error), None),
    }
}

/// Return the send phase carried directly by this transport's connector error.
///
/// A wrapped transport failure or a foreign source returns `None`, which callers
/// must treat as unknown or [`SendPhase::MaybeSent`].
pub fn send_phase_of(error: &ConnectorError) -> Option<SendPhase> {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<TransportFailure>())
        .map(TransportFailure::phase)
}

/// Build a transport connector error using the same mapping as production.
#[cfg(any(test, feature = "test-utils"))]
pub fn transport_connector_error_for_test(phase: SendPhase) -> ConnectorError {
    connector_error(TransportFailure::for_test(phase))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
