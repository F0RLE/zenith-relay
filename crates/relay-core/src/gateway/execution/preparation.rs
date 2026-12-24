use crate::{AdapterError, error_codes, gateway::errors::api_error};
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use serde_json::Value;

#[derive(Debug)]
pub(super) enum PreparationError {
    NextCandidate,
    Reject(AdapterError),
    InvalidRequest(&'static str),
}

impl PreparationError {
    pub(super) fn skip(error: AdapterError, last_error: &mut Option<AdapterError>) -> Self {
        *last_error = Some(error);
        Self::NextCandidate
    }

    pub(super) fn from_adapter(error: AdapterError, last_error: &mut Option<AdapterError>) -> Self {
        if error.is_route_incompatible() {
            Self::skip(error, last_error)
        } else {
            Self::Reject(error)
        }
    }
}

pub(super) fn encode_body(body: &Value) -> Result<Vec<u8>, PreparationError> {
    serde_json::to_vec(body)
        .map_err(|_| PreparationError::InvalidRequest("request body could not be serialized"))
}

pub(super) fn invalid_request_response(message: &str) -> Response<Body> {
    api_error(
        StatusCode::BAD_REQUEST,
        message,
        error_codes::INVALID_REQUEST,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_route_incompatibility_updates_the_last_adapter_error() {
        let mut last = None;
        let incompatible = AdapterError::parameter_unsupported_for("service_tier");
        assert!(matches!(
            PreparationError::from_adapter(incompatible, &mut last),
            PreparationError::NextCandidate
        ));
        assert_eq!(last, Some(incompatible));

        let invalid = AdapterError::invalid_request();
        assert!(matches!(
            PreparationError::from_adapter(invalid, &mut last),
            PreparationError::Reject(error) if error == invalid
        ));
        assert_eq!(last, Some(incompatible));
    }
}
