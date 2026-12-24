use zenith_relay_core::gateway::hosted::HostedServiceIssue;

/// Keep the settlement warning even when the service gave a specific reason.
pub(in crate::inference) fn explanation(code: &str, issue: Option<HostedServiceIssue>) -> String {
    let cause = match issue {
        Some(HostedServiceIssue::Access) => "The service denied access.",
        Some(HostedServiceIssue::Billing) => "The model service reported a billing restriction.",
        Some(HostedServiceIssue::Busy) => "The service is overloaded.",
        Some(HostedServiceIssue::Timeout) => "The wait for a response timed out.",
        Some(HostedServiceIssue::Limit) => "The service reached a request limit.",
        Some(HostedServiceIssue::Daily) => "The service reached its daily quota.",
        Some(HostedServiceIssue::Quota) => "The service reached its quota.",
        Some(HostedServiceIssue::Budget) => "The service reached its spending limit.",
        None => return public_message(code).into(),
    };
    match code {
        "relay_outcome_pending" => {
            format!("{cause} The request may have run. Check its status before resending.")
        }
        "relay_upstream_failed" => {
            format!("{cause} Output may be partial. Check the request status.")
        }
        "relay_image_rejected" => format!("{cause} The hold was released."),
        "relay_capacity" | "relay_count_upstream_failure" => cause.into(),
        _ => public_message(code).into(),
    }
}

/// Only public service codes select client text. Route, supplier, transport
/// and settlement evidence belongs to the owner's diagnostics.
pub(in crate::inference) fn public_message(code: &str) -> &'static str {
    match code {
        "relay_invalid_key" => {
            "The Relay API key is missing or invalid. Check the key and authentication header."
        }
        "relay_invalid_request" => {
            "Relay could not accept this request. Check the endpoint, headers and request fields."
        }
        "relay_request_too_large" => {
            "The request exceeds the Relay size limit. Reduce the request body."
        }
        "relay_insufficient_balance" => {
            "The available balance does not cover this request. Check your balance and pending holds."
        }
        "relay_balance_reserved" => {
            "Other requests are holding part of the balance. Check the balance again after they settle."
        }
        "relay_key_budget_exceeded" => {
            "This request exceeds the API key's remaining budget. Check the key's spending limit."
        }
        "relay_model_unavailable" => {
            "This model or feature is unavailable to this key. Check the model catalog with the same key."
        }
        "relay_websocket_unavailable" => {
            "This request is not available over WebSocket. Check the model's supported transports."
        }
        "relay_websocket_upgrade_required" => "Open a WebSocket connection to use this endpoint.",
        "websocket_connection_limit_reached" => {
            "The WebSocket lifetime has expired. Reconnect before starting another turn."
        }
        "previous_response_not_found" => {
            "Previous response not found. Check the response ID and the last turn before supplying the full history."
        }
        "relay_continuation_unavailable" => {
            "Relay cannot resume this conversation. Supply the full history instead of a continuation reference."
        }
        "response_continuation_unavailable" => {
            "Relay cannot restore the original tool turn. Start a new conversation."
        }
        "relay_idempotency_key_required" => {
            "An idempotency key is required. Use the same key for the same operation."
        }
        "relay_idempotency_conflict" => {
            "This idempotency key belongs to a different request. Check the original operation before using a new key."
        }
        "relay_request_in_progress" => {
            "This operation is already in progress. Check its status instead of sending it again."
        }
        "relay_request_result_unavailable" => {
            "Relay cannot return the original result again. Check the request status before starting a new operation."
        }
        "relay_outcome_pending" => {
            "The request may have run. Check its status before resending it to avoid duplicate work or charges."
        }
        "relay_upstream_failed" => {
            "The service reported a failed response. Treat any output as partial and check the request status."
        }
        "relay_not_dispatched" => {
            "Relay could not send this request to an eligible service. No generation was started."
        }
        "relay_capacity" => "Relay is at capacity. Wait before making another request.",
        "relay_unavailable" => {
            "Relay is temporarily unavailable. Check the original operation before resending it."
        }
        "relay_cache_not_found" => {
            "The cached content was not found or is not available to this key."
        }
        "relay_cache_unavailable" => {
            "Cached content is unavailable for this request. Check the model and cache reference."
        }
        "relay_cache_rejected" => {
            "The cache operation was rejected. Check the cache fields and content."
        }
        "relay_count_unavailable" => {
            "Token counting is unavailable for this model or key. Check GET /v1/models."
        }
        "relay_count_rejected" => {
            "The token count request was rejected. Check the model and input format."
        }
        "relay_count_upstream_failure" => {
            "The token counting service did not return a usable count."
        }
        "relay_image_rejected" => "The service declined the image request. The hold was released.",
        "thread_not_found" => {
            "The parent thread is unavailable. Start a new thread with the full history."
        }
        "thread_unsupported_request" => {
            "This request cannot use message threads. Check the thread options."
        }
        "thread_fingerprint_mismatch" => "The request does not match the parent thread's settings.",
        "thread_continue_in_flight" => "Another continuation is in progress. Wait for its result.",
        "thread_already_continued" => {
            "This thread has already been continued. Use the latest parent."
        }
        "not_found" => "The requested resource was not found or is not available to this key.",
        _ => {
            "Relay could not confirm the result. Check the request status before resending. Keep the error code and request ID if available."
        }
    }
}
