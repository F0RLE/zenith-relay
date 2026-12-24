//! Provider limits and failure effects. Dispatch evidence and retry decisions stay in the gateway.
use crate::error_codes;

pub(crate) mod limits;

pub(crate) fn failure_category_requires_cooldown(category: &str) -> bool {
    !failure_category_is_request_terminal(category)
        && !matches!(
            category,
            error_codes::CLIENT_CANCELLED
                | error_codes::RELAY_OUTCOME_PENDING
                | error_codes::RELAY_UPSTREAM_FAILED
                | error_codes::UPSTREAM_BODY
                | error_codes::RESPONSE_AFFINITY_MISS
                | error_codes::RESPONSE_INCOMPLETE
                | error_codes::UPSTREAM_CANCELLED
                | error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND
        )
}

/// A terminal or cancelled request does not cool the route. Capacity, overload,
/// and gateway failures may cool the route without marking the account unavailable.
pub(crate) fn failure_category_affects_account_state(category: &str) -> bool {
    failure_category_requires_cooldown(category)
        && error_codes::ProviderLimit::for_category(category).is_none()
        && !matches!(
            category,
            error_codes::UPSTREAM_MODEL_NOT_FOUND
                | error_codes::UPSTREAM_EDGE_CHALLENGE
                | error_codes::UPSTREAM_MODEL_UNSUPPORTED
                | error_codes::UPSTREAM_MODEL_UNAVAILABLE
                | error_codes::UPSTREAM_USAGE_NOT_INCLUDED
                | error_codes::UPSTREAM_MODEL_CAPACITY
                | error_codes::UPSTREAM_OVERLOADED
                | error_codes::UPSTREAM_SERVER_ERROR
                | error_codes::UPSTREAM_BAD_GATEWAY
                | error_codes::UPSTREAM_UNAVAILABLE
                | error_codes::UPSTREAM_GATEWAY_TIMEOUT
                | error_codes::UPSTREAM_REQUEST_TIMEOUT
                | error_codes::UPSTREAM_CONFLICT
                | error_codes::IMAGE_GENERATION_NOT_ENABLED
                | error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID
                | error_codes::ADAPTER_UPSTREAM_STREAM_INVALID
        )
}

/// These explicit admission refusals take precedence over body-based repairs.
pub(crate) fn blocks_rejection_repair(category: &str) -> bool {
    matches!(
        category,
        error_codes::UPSTREAM_TURN_RATE_LIMITED
            | error_codes::UPSTREAM_SESSION_BUDGET_EXCEEDED
            | error_codes::UPSTREAM_INVALID_WORKSPACE
            | error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID
            | error_codes::UPSTREAM_ACCESS_PROGRAM_NOT_ENABLED
    )
}

pub(crate) fn failure_category_is_request_terminal(category: &str) -> bool {
    blocks_rejection_repair(category)
        || matches!(
            category,
            error_codes::UPSTREAM_TOOL_CALL_MISMATCH
                | error_codes::HTTP_HEADERS_TIMEOUT
                | error_codes::HTTP_SEND_START_TIMEOUT
                | error_codes::SIWC_WEBSOCKET_REQUIRED
                | error_codes::STREAM_EVENT_TOO_LARGE
                | error_codes::UPSTREAM_SIWC_NOT_ELIGIBLE
                | error_codes::UPSTREAM_CONTEXT_TOO_LARGE
                | error_codes::UPSTREAM_ENCRYPTED_CONTENT_INVALID
                | error_codes::UPSTREAM_INSTRUCTIONS_REQUIRED
                | error_codes::UPSTREAM_CONTENT_POLICY
                | error_codes::UPSTREAM_PAYLOAD_TOO_LARGE
                | error_codes::UPSTREAM_UNSUPPORTED_REQUEST
                | error_codes::UPSTREAM_WEBSOCKET_UNSUPPORTED
                | error_codes::UPSTREAM_WEBSOCKET_CONNECTION_LIMIT
                | error_codes::UPSTREAM_WEBSOCKET_HANDSHAKE_REJECTED
                | error_codes::UPSTREAM_INVALID_REQUEST
        )
}

pub(crate) fn basis_points_transport_rejected(status: u16, category: Option<&str>) -> bool {
    if status == 401 && category == Some(error_codes::UPSTREAM_UNAUTHORIZED) {
        // The token authority expires only the rejected bearer and preserves
        // its refresh token. Generation telemetry must not turn this into a
        // hard reauthentication state that prevents next-request recovery.
        return true;
    }
    // An explicit credential or account failure applies to the connection,
    // even when Basis Points returns it as an access or rate-limit refusal.
    if matches!(
        category,
        Some(
            error_codes::UPSTREAM_UNAUTHORIZED
                | error_codes::UPSTREAM_ACCOUNT_DISABLED
                | error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED
                | error_codes::UPSTREAM_REFRESH_TOKEN_REUSED
                | error_codes::UPSTREAM_REGION_UNSUPPORTED
        )
    ) {
        return false;
    }
    matches!(status, 403 | 429) || category == Some(error_codes::UPSTREAM_MODEL_UNAVAILABLE)
}
