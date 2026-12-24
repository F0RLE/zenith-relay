use super::super::super::compaction::{compaction_document, validate_compaction_output};
use super::super::super::errors::AttemptFailure;
use super::super::super::now_ms;
use super::super::super::request::AccountEndpoint;
use super::super::super::response::{
    UpstreamBodyFailure, assemble_account_sse, emit_usage, populate_decoded_tokens, proxy_response,
    proxy_sse_response, validate_responses_terminal, validate_upstream_response,
};
use super::super::super::terminal::settle_successful_attempt;
use super::super::super::turn_state::relay_account_response_header;
use super::super::basis_points::synthetic_stream;
use super::super::bind_responses_turn;
use super::super::rejection::reject_adapter_attempt;
use super::ReturnedAccountAttempt;
use crate::protocol::completion::ResponseCompletion;
use crate::usage::UsageEvent;
use axum::body::Body;
use axum::http::Response;
use serde_json::Value;

pub(super) struct AccountSuccessInput<'a> {
    pub(super) buffer: crate::gateway::buffers::Charge,
    pub(super) response: ReturnedAccountAttempt<'a>,
    pub(super) bps_catalog: Option<super::super::basis_points::RequestCatalog>,
    pub(super) request: &'a Value,
    pub(super) prompt_affinity_key: Option<&'a str>,
}

/// Build the client body from a completed generation. Translation failures
/// settle the attempt without repeating accepted execution.
pub(super) fn complete_account_response(
    account_success_input: AccountSuccessInput<'_>,
    bytes: Vec<u8>,
) -> Response<Body> {
    let AccountSuccessInput {
        buffer,
        response:
            ReturnedAccountAttempt {
                endpoint,
                status,
                response_headers,
                runtime,
                lease,
                route,
                request_id,
                local_key_id,
                client_headers,
                selected_error_origin,
                mut event,
            },
        bps_catalog,
        request,
        prompt_affinity_key,
    } = account_success_input;
    let client_stream = request.get("stream").and_then(Value::as_bool) == Some(true);
    let expected_model = runtime
        .block_degraded_routes_enabled()
        .then_some(route.source_model.as_str());
    let AccountResponse {
        json,
        mut original,
        completion,
    } = match account_response(
        bytes,
        endpoint,
        expected_model,
        route.account_transport == crate::runtime::AccountTransport::Siwc,
        &mut event,
    ) {
        Ok(response) => response,
        Err(rejected) => {
            let mut failure = rejected.failure;
            // This account-only endpoint has already collected a full response.
            // Reject the result without starting another generation.
            failure.execution = crate::scheduler::rotation::ExecutionObservation::accepted();
            event.success = false;
            event.http_status = failure.status.as_u16();
            event.error_category = Some(failure.category.to_string());
            let failure_state = super::super::super::errors::settle_route_failure(
                runtime,
                lease,
                route,
                &failure,
                response_headers,
            );
            super::super::super::errors::apply_failure_state(&mut event, failure_state);
            emit_usage(runtime, event);
            return super::super::attempt_error_response(
                failure,
                rejected.preserved.as_ref(),
                selected_error_origin,
                request_id,
            );
        }
    };
    let completed = completion == ResponseCompletion::Completed;
    event.success = completed;
    event.error_category =
        (!completed).then(|| crate::error_codes::RESPONSE_INCOMPLETE.to_string());
    let as_stream = bps_catalog.is_some() && client_stream;
    let client_json = if let Some(mut bps_catalog) = bps_catalog {
        original = None;
        super::super::basis_points::response::translate_response_with_catalog(
            json,
            request,
            &mut bps_catalog,
            Some(&runtime.agent_message_context(local_key_id)),
        )
    } else {
        Ok(json)
    };
    let (client_json, wire) = match client_json.and_then(|json| {
        let wire = if as_stream {
            synthetic_stream(&json)?
        } else if let Some(bytes) = original {
            bytes
        } else {
            serde_json::to_vec(&json)
                .map_err(|_| crate::AdapterError::upstream_response_invalid())?
        };
        Ok((json, wire))
    }) {
        Ok(completed) => completed,
        Err(error) => {
            return reject_adapter_attempt(runtime, lease, event, error, selected_error_origin);
        }
    };
    if completed {
        settle_successful_attempt(lease, &mut event);
        runtime.bind_prompt_affinity_for_lease(prompt_affinity_key, lease, now_ms());
        bind_responses_turn(
            runtime,
            local_key_id,
            route,
            request,
            &route.source_model,
            &client_json,
            true,
        );
    } else {
        lease.settle_rotation_terminal(now_ms());
    }
    emit_usage(runtime, event);
    let Ok(body) = buffer.into_body(wire) else {
        return super::super::super::buffers::undeliverable();
    };
    let mut response = if as_stream {
        proxy_sse_response(status, response_headers, body)
    } else {
        proxy_response(status, response_headers, body)
    };
    if as_stream || route.account_id.is_some() {
        relay_account_response_header(client_headers, response_headers, &mut response);
    }
    response
}

struct AccountResponse {
    json: Value,
    original: Option<Vec<u8>>,
    completion: ResponseCompletion,
}

fn account_response(
    bytes: Vec<u8>,
    endpoint: AccountEndpoint,
    expected_model: Option<&str>,
    siwc_route: bool,
    event: &mut UsageEvent,
) -> Result<AccountResponse, Box<UpstreamBodyFailure>> {
    let original = serde_json::from_slice(&bytes).ok();
    populate_decoded_tokens(event, &bytes, original.as_ref());
    let is_json = original.is_some();
    let (mut body, validation) = match original {
        Some(body) => {
            let validation = validate_upstream_response(&body, &bytes, expected_model);
            (body, validation)
        }
        // The SSE collector validates the original frames, not a reconstructed JSON envelope.
        None => (assemble_account_sse(&bytes, expected_model)?, Ok(())),
    };
    let wrap_compaction = siwc_route && endpoint == AccountEndpoint::Compact;
    if wrap_compaction {
        crate::protocol::wrap_compaction_response(&mut body).map_err(|_| {
            Box::new(AttemptFailure::stream(crate::error_codes::COMPACTION_RESPONSE_INVALID).into())
        })?;
    }
    // For SIWC compact, an invalid summary takes precedence over JSON rejection details.
    validation?;
    let completion = match endpoint {
        AccountEndpoint::Wake => validate_responses_terminal(&body)?,
        AccountEndpoint::Compact => {
            if wrap_compaction {
                body = compaction_document(body).map_err(|failure| Box::new((*failure).into()))?;
            } else {
                validate_compaction_output(&body).map_err(|failure| Box::new((*failure).into()))?;
            }
            ResponseCompletion::Completed
        }
        AccountEndpoint::AlphaSearch => ResponseCompletion::Completed,
    };
    Ok(AccountResponse {
        json: body,
        original: (is_json && !wrap_compaction).then_some(bytes),
        completion,
    })
}
