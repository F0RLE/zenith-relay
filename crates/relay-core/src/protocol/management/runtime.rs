use super::*;

pub const DEFAULT_MAX_RETRY_CANDIDATES: u8 = 3;
pub const MIN_MAX_RETRY_CANDIDATES: u8 = 1;
pub const MAX_MAX_RETRY_CANDIDATES: u8 = 8;
pub const DEFAULT_QUOTA_REQUEST_TIMEOUT_SECONDS: u64 = 20;
pub const MIN_QUOTA_REQUEST_TIMEOUT_SECONDS: u64 = 10;
pub const MAX_QUOTA_REQUEST_TIMEOUT_SECONDS: u64 = 20;

pub fn max_retry_candidates_in_range(candidate_count: u8) -> bool {
    (MIN_MAX_RETRY_CANDIDATES..=MAX_MAX_RETRY_CANDIDATES).contains(&candidate_count)
}

pub fn quota_request_timeout_in_range(seconds: u64) -> bool {
    (MIN_QUOTA_REQUEST_TIMEOUT_SECONDS..=MAX_QUOTA_REQUEST_TIMEOUT_SECONDS).contains(&seconds)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientWireApi {
    Responses,
    ChatCompletions,
    Messages,
    Gemini,
    GeminiInteractions,
    Images,
}

impl From<WireApi> for ClientWireApi {
    fn from(protocol: WireApi) -> Self {
        match protocol {
            WireApi::Responses => Self::Responses,
            WireApi::ChatCompletions => Self::ChatCompletions,
            WireApi::Messages => Self::Messages,
            WireApi::Gemini => Self::Gemini,
            WireApi::GeminiInteractions => Self::GeminiInteractions,
        }
    }
}

/// Client protocols accepted by a local gateway key.
/// Image generation uses Chat Completions, so the legacy `images` scope is omitted.
pub fn local_gateway_client_wire_apis() -> Vec<ClientWireApi> {
    vec![
        ClientWireApi::Responses,
        ClientWireApi::Messages,
        ClientWireApi::ChatCompletions,
        ClientWireApi::Gemini,
        ClientWireApi::GeminiInteractions,
    ]
}

#[cfg(test)]
mod tests {
    use super::{max_retry_candidates_in_range, quota_request_timeout_in_range};

    #[test]
    fn gateway_policy_bounds_stay_closed() {
        assert!(max_retry_candidates_in_range(1));
        assert!(max_retry_candidates_in_range(8));
        assert!(!max_retry_candidates_in_range(0));
        assert!(!max_retry_candidates_in_range(9));
        assert!(quota_request_timeout_in_range(10));
        assert!(quota_request_timeout_in_range(20));
        assert!(!quota_request_timeout_in_range(9));
        assert!(!quota_request_timeout_in_range(21));
    }
}
