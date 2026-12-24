use super::errors::api_error;
use crate::error_codes;
use crate::runtime::AuthenticatedKey;
use crate::{GatewayRuntime, InferenceKeyHeaders, WireApi};
use axum::body::Body;
use axum::http::header::{HOST, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use std::net::IpAddr;

fn valid_local_host(headers: &HeaderMap) -> bool {
    let Some(host) = headers
        .get(HOST)
        .and_then(|header_value| header_value.to_str().ok())
        .and_then(|host_text| host_text.parse::<axum::http::uri::Authority>().ok())
    else {
        return false;
    };
    host.host().eq_ignore_ascii_case("localhost")
        || host
            .host()
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

pub(super) enum ClientAuthError {
    InvalidHost,
    InvalidCredential,
    ForbiddenProtocol,
}

impl ClientAuthError {
    pub(super) fn response(self) -> Response<Body> {
        match self {
            Self::InvalidHost => api_error(
                StatusCode::MISDIRECTED_REQUEST,
                "Host must target the local gateway",
                error_codes::INVALID_HOST,
            ),
            Self::InvalidCredential => {
                let mut response = api_error(
                    StatusCode::UNAUTHORIZED,
                    "managed gateway credential is missing or invalid",
                    error_codes::INVALID_API_KEY,
                );
                response
                    .headers_mut()
                    .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
                response
            }
            Self::ForbiddenProtocol => api_error(
                StatusCode::FORBIDDEN,
                "the managed gateway credential does not allow the requested API",
                error_codes::CLIENT_API_NOT_ALLOWED,
            ),
        }
    }
}

/// Catalogs spanning more than one protocol check their allowed routes separately.
pub(super) fn authenticate_local_client(
    runtime: &GatewayRuntime,
    headers: &HeaderMap,
    protocol: WireApi,
) -> Result<AuthenticatedKey, ClientAuthError> {
    if !valid_local_host(headers) {
        return Err(ClientAuthError::InvalidHost);
    }
    authenticate_client(runtime, headers, protocol).ok_or(ClientAuthError::InvalidCredential)
}

pub(super) fn authorize_local_client(
    runtime: &GatewayRuntime,
    headers: &HeaderMap,
    protocol: WireApi,
) -> Result<AuthenticatedKey, ClientAuthError> {
    let key = authenticate_local_client(runtime, headers, protocol)?;
    if !key.allows_client_protocol(protocol) {
        return Err(ClientAuthError::ForbiddenProtocol);
    }
    Ok(key)
}

/// LAN admission checks the same credential before the local Host is assigned.
pub(super) fn authenticate_client(
    runtime: &GatewayRuntime,
    headers: &HeaderMap,
    protocol: WireApi,
) -> Option<AuthenticatedKey> {
    runtime.authenticate_secret(InferenceKeyHeaders::for_protocol(protocol).read_local(headers)?)
}
