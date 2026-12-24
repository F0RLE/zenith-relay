mod completion;
mod failure;
mod format;
mod http;
mod pending_usage;
mod usage;

pub(in crate::gateway) use failure::UpstreamBodyFailure;
pub(in crate::gateway) use pending_usage::PendingUsageObservation;

pub(super) use crate::usage::emit_callback;
#[cfg(test)]
pub(super) use completion::completed_upstream_response;
pub(crate) use completion::proves_text_authorization_rejection;
pub(in crate::gateway) use completion::{
    AccountSseCompletion, BufferedResponseTiming, CollectedResponse, CompletedResponseBody,
    assemble_account_sse, collect_basis_points_response, collect_observed_account_body,
    has_complete_rejection_body, has_generation_evidence_body, stop_basis_points_event,
    validate_responses_terminal,
};
pub(super) use completion::{collect_upstream_response, validate_upstream_response};
pub(in crate::gateway) use format::normalize_event_stream;
pub(super) use http::{
    CompletionCallback, attach_error_diagnostics, attach_request_id, attach_retry_advice,
    attach_stream_diagnostics, proxy_error_response, proxy_json_response, proxy_response,
    proxy_sse_response, route_error_origin, upstream_body_error_response,
};
pub(super) use usage::{
    UsageAttempt, apply_json_response_usage, apply_stream_usage, apply_usage, emit_repair,
    emit_usage, find_usage, has_generated_tokens, populate_decoded_tokens, populate_tokens,
    response_id, response_service_tier, usage_event,
};

#[cfg(test)]
use usage::cache_write_ttl_from_usage;

#[cfg(test)]
mod tests;
