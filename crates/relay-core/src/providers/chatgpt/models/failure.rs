use crate::error_codes;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelDiscoveryFailureCode {
    AgentTaskInvalid,
    Forbidden,
    HttpStatus,
    EndpointNotFound,
    InvalidAccessToken,
    InvalidAccountId,
    InvalidClientVersion,
    InvalidEndpoint,
    InvalidResponse,
    RateLimited,
    ResponseTooLarge,
    Timeout,
    Transport,
    Unauthorized,
    Upstream,
}

impl ModelDiscoveryFailureCode {
    pub(crate) fn transport(timed_out: bool) -> Self {
        if timed_out {
            Self::Timeout
        } else {
            Self::Transport
        }
    }

    pub(crate) fn from_body_error(error: &crate::Error) -> Self {
        match error {
            crate::Error::UpstreamBodyTooLarge => Self::ResponseTooLarge,
            error => Self::transport(
                matches!(error, crate::Error::Upstream(error) if error.is_timeout()),
            ),
        }
    }

    /// Stable management identifier shared by desktop and server account flows.
    pub fn management_code(self) -> &'static str {
        match self {
            Self::AgentTaskInvalid => error_codes::MODELS_AGENT_TASK_INVALID,
            Self::Forbidden => error_codes::MODELS_FORBIDDEN,
            Self::HttpStatus => error_codes::MODELS_HTTP_STATUS,
            Self::EndpointNotFound => error_codes::MODELS_ENDPOINT_NOT_FOUND,
            Self::InvalidAccessToken => error_codes::MODELS_INVALID_ACCESS_TOKEN,
            Self::InvalidAccountId => error_codes::MODELS_INVALID_ACCOUNT_ID,
            Self::InvalidClientVersion => error_codes::MODELS_INVALID_CLIENT_VERSION,
            Self::InvalidEndpoint => error_codes::MODELS_INVALID_ENDPOINT,
            Self::InvalidResponse => error_codes::MODELS_INVALID_RESPONSE,
            Self::RateLimited => error_codes::MODELS_RATE_LIMITED,
            Self::ResponseTooLarge => error_codes::MODELS_RESPONSE_TOO_LARGE,
            Self::Timeout => error_codes::MODELS_TIMEOUT,
            Self::Transport => error_codes::MODELS_TRANSPORT,
            Self::Unauthorized => error_codes::MODELS_UNAUTHORIZED,
            Self::Upstream => error_codes::MODELS_UPSTREAM,
        }
    }

    pub fn is_authentication_failure(self) -> bool {
        matches!(
            self,
            Self::InvalidAccessToken | Self::InvalidAccountId | Self::Unauthorized
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelDiscoveryFailure {
    pub code: ModelDiscoveryFailureCode,
    pub retryable: bool,
    pub http_status: Option<u16>,
    pub retry_after_ms: Option<u64>,
}

impl ModelDiscoveryFailure {
    pub(crate) fn new(code: ModelDiscoveryFailureCode) -> Self {
        Self {
            code,
            retryable: false,
            http_status: None,
            retry_after_ms: None,
        }
    }

    pub(crate) fn retryable(code: ModelDiscoveryFailureCode) -> Self {
        Self {
            retryable: true,
            ..Self::new(code)
        }
    }

    pub(crate) fn from_http_status(
        status: reqwest::StatusCode,
        retry_after_ms: Option<u64>,
    ) -> Self {
        use ModelDiscoveryFailureCode as Code;
        let code = match status {
            reqwest::StatusCode::UNAUTHORIZED => Code::Unauthorized,
            reqwest::StatusCode::FORBIDDEN => Code::Forbidden,
            reqwest::StatusCode::NOT_FOUND => Code::EndpointNotFound,
            reqwest::StatusCode::TOO_MANY_REQUESTS => Code::RateLimited,
            status if status.is_server_error() => Code::Upstream,
            _ => Code::HttpStatus,
        };
        Self {
            code,
            retryable: matches!(code, Code::RateLimited | Code::Upstream),
            http_status: Some(status.as_u16()),
            retry_after_ms,
        }
    }
}

impl fmt::Display for ModelDiscoveryFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.code {
            ModelDiscoveryFailureCode::AgentTaskInvalid => {
                "Agent Identity task must be registered again"
            }
            ModelDiscoveryFailureCode::Forbidden => "model discovery is forbidden",
            ModelDiscoveryFailureCode::HttpStatus => "model discovery request was rejected",
            ModelDiscoveryFailureCode::EndpointNotFound => {
                "model catalog endpoint returned HTTP 404"
            }
            ModelDiscoveryFailureCode::InvalidAccessToken => "model access token is invalid",
            ModelDiscoveryFailureCode::InvalidAccountId => "model account id is invalid",
            ModelDiscoveryFailureCode::InvalidClientVersion => "model client version is invalid",
            ModelDiscoveryFailureCode::InvalidEndpoint => "model endpoint is invalid",
            ModelDiscoveryFailureCode::InvalidResponse => "model discovery response is invalid",
            ModelDiscoveryFailureCode::RateLimited => "model discovery is rate limited",
            ModelDiscoveryFailureCode::ResponseTooLarge => "model discovery response is too large",
            ModelDiscoveryFailureCode::Timeout => "model discovery request timed out",
            ModelDiscoveryFailureCode::Transport => "model discovery request failed",
            ModelDiscoveryFailureCode::Unauthorized => "model discovery requires authentication",
            ModelDiscoveryFailureCode::Upstream => "model discovery service failed",
        })
    }
}

impl std::error::Error for ModelDiscoveryFailure {}

#[cfg(test)]
mod tests {
    use super::{ModelDiscoveryFailure, ModelDiscoveryFailureCode as Code};
    use reqwest::StatusCode;

    #[test]
    fn http_failures_keep_the_status_and_retry_deadline() {
        for (status, code, retryable) in [
            (StatusCode::BAD_REQUEST, Code::HttpStatus, false),
            (StatusCode::UNAUTHORIZED, Code::Unauthorized, false),
            (StatusCode::FORBIDDEN, Code::Forbidden, false),
            (StatusCode::NOT_FOUND, Code::EndpointNotFound, false),
            (StatusCode::TOO_MANY_REQUESTS, Code::RateLimited, true),
            (StatusCode::SERVICE_UNAVAILABLE, Code::Upstream, true),
        ] {
            assert_eq!(
                ModelDiscoveryFailure::from_http_status(status, Some(123)),
                ModelDiscoveryFailure {
                    code,
                    retryable,
                    http_status: Some(status.as_u16()),
                    retry_after_ms: Some(123),
                }
            );
        }
    }
}
