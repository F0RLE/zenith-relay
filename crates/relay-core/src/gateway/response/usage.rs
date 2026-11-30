use super::super::now_ms;
use crate::protocol::token_counts::{
    GeminiTokenFields, messages_total_input, output_reasoning_tokens, output_with_reasoning,
};
use crate::runtime::{AccountTransport, ExecutorRoute};
use crate::usage::{ReasoningEffortDiagnostics, normalize_reported_cache_ttls};
use crate::{
    GatewayRuntime, ObservedServiceTier, ToolUseDiagnostics, UsageEvent,
    normalize_observed_service_tier,
};
use serde_json::Value;

pub(in crate::gateway) struct UsageAttempt<'a> {
    pub(in crate::gateway) request_id: &'a str,
    pub(in crate::gateway) attempt: u16,
    pub(in crate::gateway) local_key_id: &'a str,
    pub(in crate::gateway) route: &'a ExecutorRoute,
    pub(in crate::gateway) reasoning_effort: Option<&'a ReasoningEffortDiagnostics>,
    pub(in crate::gateway) requested_model: &'a str,
    pub(in crate::gateway) tool_use: ToolUseDiagnostics,
}

pub(in crate::gateway) fn usage_event(
    attempt: UsageAttempt<'_>,
    success: bool,
    http_status: u16,
    error_category: Option<String>,
    latency_ms: u64,
) -> UsageEvent {
    let UsageAttempt {
        request_id,
        attempt,
        local_key_id,
        route,
        reasoning_effort,
        requested_model,
        tool_use,
    } = attempt;
    let mut routing = route.routing.clone();
    if let Some(diagnostics) = routing.as_mut() {
        diagnostics.endpoint_kind = Some(match route.account_transport {
            AccountTransport::NativeResponses => route
                .adapter
                .route_suffix(route.client_wire_api)
                .to_string(),
            AccountTransport::ExcelBasisPoints => "excel_basis_points".to_string(),
            AccountTransport::Siwc => "chatgpt_siwc".to_string(),
        });
    }
    let mut event = UsageEvent {
        request_id: request_id.to_string(),
        attempt,
        local_key_id: local_key_id.to_string(),
        source_id: route.source_id.clone(),
        candidate_id: Some(route.candidate_id.clone()),
        account_id: route.account_id.clone(),
        account_token_generation: route.account_token_generation,
        account_token_revision: route.account_token_revision.clone(),
        client_context_id: route.client_context_id.clone(),
        routing,
        requested_model: Some(requested_model.to_string()),
        resolved_model: Some(route.source_model.clone()),
        requested_reasoning_effort: None,
        effective_reasoning_effort: None,
        wire_api: route.client_wire_api,
        transport: route.client_transport,
        service_tier: route.service_tier,
        applied_service_tier: None,
        success,
        http_status,
        error_category,
        tool_use,
        cooldown_scope: None,
        retry_at_ms: None,
        consecutive_failures: None,
        latency_ms,
        ttft_ms: None,
        generation_ms: None,
        input_tokens: None,
        cached_input_tokens: None,
        cache_write_input_tokens: None,
        // Read the applied window from upstream usage or response metadata.
        cache_write_ttl: None,
        reasoning_tokens: None,
        output_tokens: None,
        total_tokens: None,
        upstream_error: None,
        quota_snapshot: None,
        image_usage: None,
    };
    if let Some(reasoning_effort) = reasoning_effort {
        reasoning_effort.apply_to(&mut event);
    }
    event
}

pub(in crate::gateway) fn populate_tokens(event: &mut UsageEvent, response_body: &[u8]) {
    let payload = serde_json::from_slice::<Value>(response_body).ok();
    populate_decoded_tokens(event, response_body, payload.as_ref());
}

pub(in crate::gateway) fn populate_decoded_tokens(
    event: &mut UsageEvent,
    response_body: &[u8],
    response_payload: Option<&Value>,
) {
    let Some(response_payload) = response_payload else {
        // Buffered BPS failures can still contain usage in complete SSE frames.
        // Observe those frames without treating a truncated response as success.
        let mut offset = 0;
        let mut usage_snapshot = None;
        while let Some(end) = crate::protocol::sse::event_end(&response_body[offset..]) {
            let data = crate::protocol::sse::event_data(&response_body[offset..offset + end]);
            if let Ok(payload) = serde_json::from_slice::<Value>(&data) {
                event.observe_response_metadata(&payload);
                event.tool_use.observe_provider_usage(&payload);
                if let Some(tier) = response_service_tier(&payload) {
                    event.applied_service_tier = Some(tier);
                }
                if let Some(usage) = find_usage(&payload) {
                    let _ = crate::protocol::merge_usage(&mut usage_snapshot, usage);
                }
            }
            offset += end;
        }
        if let Some(snapshot) = usage_snapshot {
            apply_usage(event, &snapshot);
        }
        return;
    };
    event.tool_use.set_terminal_response(response_payload);
    apply_json_response_usage(event, response_payload);
}

pub(in crate::gateway) fn apply_json_response_usage(
    event: &mut UsageEvent,
    response_payload: &Value,
) {
    event.observe_response_metadata(response_payload);
    event.applied_service_tier = response_service_tier(response_payload);
    if let Some(usage) = find_usage(response_payload) {
        apply_usage(event, usage);
    }
}

pub(in crate::gateway) fn response_service_tier(
    response_payload: &Value,
) -> Option<ObservedServiceTier> {
    std::iter::successors(Some(response_payload), |nested_response| {
        nested_response.get("response")
    })
    .take(3)
    .filter_map(|response_object| response_object.get("service_tier").and_then(Value::as_str))
    .last()
    .and_then(normalize_observed_service_tier)
}

pub(in crate::gateway) fn emit_repair(runtime: &GatewayRuntime, mut event: UsageEvent) {
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = Some(crate::AttemptOutcome::RetryRepair);
    }
    emit_usage(runtime, event);
}

pub(in crate::gateway) fn emit_usage(runtime: &GatewayRuntime, mut event: UsageEvent) {
    if !runtime.diagnostics_enabled()
        && let Some(routing) = event.routing.as_mut()
    {
        routing.images = None;
    }
    event.normalize_client_cancellation();
    if event.success
        && event.error_category.is_none()
        && let Some(origin) = runtime.request_origin(&event.request_id)
    {
        event.error_category = Some(format!("codex_{origin}"));
    }
    if event
        .account_id
        .as_deref()
        .is_some_and(|account_id| !runtime.account_candidate_is_active(account_id))
    {
        return;
    }
    let observed_at_ms = now_ms();
    runtime.finish_cache_context(&mut event, observed_at_ms);
    if let Some(snapshot) = runtime.apply_usage_event(&event, observed_at_ms) {
        event.quota_snapshot = Some(snapshot);
    }
    runtime.observe_request_usage(&mut event);
    emit_callback(&runtime.usage, event);
}

pub(in crate::gateway) fn emit_callback(callback: &crate::UsageCallback, event: UsageEvent) {
    let mut event = event;
    event.normalize_client_cancellation();
    let local_failure = event.error_origin() == Some(crate::ErrorOrigin::Relay);
    if !event.success
        && event.error_category.as_deref() != Some(crate::error_codes::CLIENT_CANCELLED)
        && let Some(transport) = event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
        && transport.failure_kind.is_none()
    {
        transport.failure_kind = if local_failure {
            Some(crate::usage::TransportFailureKind::Local)
        } else if event.upstream_error.is_some()
            || transport
                .upstream_http_status
                .is_some_and(|status| status >= 400)
        {
            Some(crate::usage::TransportFailureKind::Upstream)
        } else {
            None
        };
    }
    if let Some(routing) = event.routing.as_mut()
        && event.success
    {
        routing.attempt_outcome = Some(crate::AttemptOutcome::Completed);
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(event)));
}

pub(in crate::gateway) fn apply_stream_usage(
    event: &mut UsageEvent,
    usage_snapshot: &mut Option<Value>,
    usage: Option<&Value>,
) {
    if let Some(snapshot) =
        usage.and_then(|usage| crate::protocol::merge_usage(usage_snapshot, usage))
    {
        apply_usage(event, snapshot);
    }
}

pub(in crate::gateway) fn apply_usage(event: &mut UsageEvent, usage: &Value) {
    let gemini = gemini_fields(usage);
    let reported_input_tokens = usage
        .get("input_tokens")
        .or_else(|| usage.get("total_input_tokens"))
        .or_else(|| usage.get("prompt_tokens"))
        .or(gemini.input)
        .and_then(Value::as_u64);
    let anthropic_cache_read_tokens = usage.get("cache_read_input_tokens").and_then(Value::as_u64);
    let anthropic_cache_write_tokens = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64);
    if reported_input_tokens.is_some() {
        event.input_tokens = messages_total_input(
            reported_input_tokens,
            anthropic_cache_read_tokens,
            anthropic_cache_write_tokens,
        );
    }
    let cached_input_tokens = usage
        .get("input_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .or_else(|| {
            usage
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
        })
        .or_else(|| usage.get("cached_tokens"))
        .or_else(|| usage.get("total_cached_tokens"))
        .or_else(|| usage.get("cache_read_input_tokens"))
        .or_else(|| usage.get("prompt_cache_hit_tokens"))
        .or(gemini.cached)
        .and_then(Value::as_u64);
    if let Some(cached_input_tokens) = cached_input_tokens {
        event.cached_input_tokens = Some(cached_input_tokens);
    }
    let cache_write_input_tokens = [
        "/input_tokens_details/cache_write_tokens",
        "/prompt_tokens_details/cache_write_tokens",
        "/cache_write_tokens",
        "/cache_creation_input_tokens",
    ]
    .into_iter()
    .find_map(|path| usage.pointer(path).and_then(Value::as_u64));
    if let Some(cache_write_input_tokens) = cache_write_input_tokens {
        event.cache_write_input_tokens = Some(cache_write_input_tokens);
    }
    if let Some(ttl) = cache_write_ttl_from_usage(usage) {
        event.cache_write_ttl = Some(ttl);
    }
    let (output_tokens, reasoning_tokens) = generated_token_counts(usage, &gemini);
    if let Some(reasoning_tokens) = reasoning_tokens {
        event.reasoning_tokens = Some(reasoning_tokens);
    }
    if let Some(output_tokens) = output_tokens {
        event.output_tokens = output_tokens;
    }
    let reported_total = usage
        .get("total_tokens")
        .or(gemini.total)
        .and_then(Value::as_u64);
    let derived_total = event
        .input_tokens
        .zip(event.output_tokens)
        .and_then(|(input, output)| input.checked_add(output));
    event.total_tokens = reported_total.or(derived_total);
}

fn gemini_fields(usage: &Value) -> GeminiTokenFields<'_> {
    GeminiTokenFields::read(usage.get("usageMetadata").unwrap_or(usage))
}

// No output field leaves the previous observation intact; a reported but
// unusable count (including overflow) clears it.
fn generated_token_counts(
    usage: &Value,
    gemini: &GeminiTokenFields<'_>,
) -> (Option<Option<u64>>, Option<u64>) {
    let interactions_output = usage.get("total_output_tokens");
    let interactions_thoughts = usage.get("total_thought_tokens");
    let extra_reasoning = if interactions_output.is_some() {
        interactions_thoughts
    } else if gemini.candidates.is_some() {
        gemini.thoughts
    } else {
        None
    };
    let output_tokens = usage
        .get("output_tokens")
        .or(interactions_output)
        .or_else(|| usage.get("completion_tokens"))
        .or(gemini.candidates)
        .map(|count| {
            output_with_reasoning(count.as_u64(), extra_reasoning.and_then(Value::as_u64))
        });
    let reasoning_tokens = usage
        .get("reasoning_tokens")
        .or(interactions_thoughts)
        .and_then(Value::as_u64)
        .or_else(|| output_reasoning_tokens(usage))
        .or_else(|| {
            usage
                .pointer("/completion_tokens_details/reasoning_tokens")
                .and_then(Value::as_u64)
        })
        .or_else(|| gemini.thoughts.and_then(Value::as_u64));
    (output_tokens, reasoning_tokens)
}

pub(in crate::gateway) fn has_generated_tokens(response_payload: &Value) -> bool {
    find_usage(response_payload).is_some_and(|usage| {
        let (output, reasoning) = generated_token_counts(usage, &gemini_fields(usage));
        output.flatten().is_some_and(|tokens| tokens > 0)
            || reasoning.is_some_and(|tokens| tokens > 0)
    })
}

pub(in crate::gateway) fn find_usage(response_payload: &Value) -> Option<&Value> {
    [
        "/usage",
        "/interaction/usage",
        "/usageMetadata",
        "/message/usage",
        "/response/usage",
        "/response/response/usage",
    ]
    .into_iter()
    .find_map(|path| {
        response_payload
            .pointer(path)
            .filter(|usage| usage.as_object().is_some_and(|fields| !fields.is_empty()))
    })
}

pub(in crate::gateway) fn response_id(response_payload: &Value) -> Option<&str> {
    response_payload
        .pointer("/response/response/id")
        .or_else(|| response_payload.pointer("/interaction/id"))
        .or_else(|| response_payload.pointer("/response/id"))
        .or_else(|| response_payload.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|response_id| !response_id.is_empty())
}

pub(in crate::gateway::response) fn cache_write_ttl_from_usage(usage: &Value) -> Option<String> {
    let mut windows = crate::usage::reported_cache_write_buckets(usage)
        .filter(|(_, count)| *count > 0)
        .map(|(ttl, _)| ttl.to_string())
        .collect::<Vec<_>>();
    let mut usage_objects = vec![usage];
    for field in [
        "input_tokens_details",
        "prompt_tokens_details",
        "inputTokensDetails",
        "promptTokensDetails",
    ] {
        if let Some(details) = usage.get(field) {
            usage_objects.push(details);
        }
    }

    for usage_object in usage_objects {
        for field in [
            "cache_write_ttl",
            "cacheWriteTtl",
            "cache_creation_ttl",
            "cacheCreationTtl",
        ] {
            if let Some(ttl_value) = usage_object.get(field).and_then(Value::as_str) {
                windows.push(ttl_value.to_string());
            }
        }

        if let Some(usage_fields) = usage_object.as_object() {
            for (usage_field_name, usage_token_value) in usage_fields {
                if usage_token_value
                    .as_u64()
                    .is_some_and(|token_count| token_count > 0)
                    && let Some(window) = cache_window_from_token_field(usage_field_name)
                {
                    windows.push(window);
                }
            }
        }
    }
    normalize_reported_cache_ttls(&windows.join(","))
}

fn cache_window_from_token_field(key: &str) -> Option<String> {
    let normalized = key.to_ascii_lowercase();
    [
        "cache_creation_input_tokens_",
        "cache_creation_tokens_",
        "cachecreationinputtokens",
        "cachecreationtokens",
        "cache_write_input_tokens_",
        "cachewriteinputtokens",
        "cache_write_tokens_",
        "cachewritetokens",
    ]
    .into_iter()
    .find_map(|prefix| normalized.strip_prefix(prefix))
    .map(str::to_string)
}
