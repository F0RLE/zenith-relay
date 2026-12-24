//! A conversion is a property of one qualified HTTP route, never a fallback.
//! Reuse the gateway codecs, but meter the original supplier response.
use super::{HOSTED_TEXT_BODY_BYTES, HostedAttempt, HostedTextRequest, MAX_REPLY_BYTES};
use crate::protocol::{
    AdapterRequestContext, AdapterResponse, MessagesReasoningMode, PreparedAdapterRequest,
};
use crate::providers::partner::{self, Provider};
use crate::sources::CacheWriteTtl;
use crate::{ProviderSource, SourceAdapter, WireApi};
use serde_json::Value;

mod history;
pub(super) use history::Binding;
pub use history::{HostedConversionCommit, HostedConversionHistory, HostedConversionTarget};

pub(super) struct Prepared {
    pub request: PreparedAdapterRequest,
    pub binding: Option<Binding>,
    pub function_tools: bool,
    pub preserve_native: bool,
}

pub(super) fn ultra_grant(source: &ProviderSource) -> bool {
    source.wire_api == WireApi::GeminiInteractions
        && source.proxy_url.is_none()
        && Provider::hosted_route(&source.base_url)
            == Some((Provider::GoogleUltra, source.wire_api))
        && partner::bearer(&source.api_key).is_some_and(|(p, _)| p == Provider::GoogleUltra)
}

/// Eligible physical routes, not an assertion that a probe succeeded or a
/// credential is present. The qualifier and the sender must agree on the pair.
pub fn hosted_conversion_wire(endpoint: &str, client: WireApi) -> Option<WireApi> {
    let (provider, wire) = Provider::hosted_route(endpoint)?;
    if client == wire || SourceAdapter::between(client, wire).is_none() {
        return None;
    }
    match (provider, wire) {
        (Provider::Claude, WireApi::Messages)
        | (Provider::Antigravity, WireApi::Gemini)
        | (Provider::GoogleUltra, WireApi::GeminiInteractions)
        | (Provider::KimiAi, WireApi::Responses | WireApi::ChatCompletions) => Some(wire),
        _ => None,
    }
}

fn portable_request(text: &HostedTextRequest) -> Option<Value> {
    let mut request: Value = serde_json::from_slice(text.body()).ok()?;
    if text.wire == WireApi::Gemini {
        // Admission always pins TEXT for the native endpoint. The converted
        // endpoints are text-only already; no foreign modality is portable.
        let config = request["generationConfig"].as_object_mut()?;
        let modalities = config.shift_remove("responseModalities")?;
        if !matches!(modalities.as_array()?.as_slice(), [value] if value == "TEXT") {
            return None;
        }
    }
    Some(request)
}

pub(super) fn allowed(source: &ProviderSource, client: WireApi) -> bool {
    client == source.wire_api
        || (hosted_conversion_wire(&source.base_url, client) == Some(source.wire_api)
            && source.proxy_url.is_none()
            && partner::bearer(&source.api_key)
                .is_some_and(|(p, _)| Provider::for_endpoint(&source.base_url) == Some(p)))
}

pub(super) fn prepare(
    text: &HostedTextRequest,
    attempt: &HostedAttempt,
    runtime: &super::HostedTextRuntime,
) -> Option<(Vec<u8>, Prepared)> {
    let wire = runtime.wire;
    let adapter = SourceAdapter::between(text.wire, wire)?;
    let preserve_native = text.wire == wire && runtime.ultra;
    if (!preserve_native && hosted_conversion_wire(&runtime.endpoint, text.wire) != Some(wire))
        || attempt.gemini_cache.is_some()
        || !text.supports_http_conversion()
    {
        return None;
    }
    let request = portable_request(text)?;
    let binding = Binding::new(runtime.history.as_ref(), attempt, &runtime.endpoint);
    let previous = if text.tool_history {
        Some(binding.as_ref()?.previous(&request)?)
    } else {
        None
    };
    // An ID namespaces the rendered response; it confers no permission
    // to fetch a previous turn.
    let scope = serde_json::to_string(&(
        &attempt.workspace_id,
        &attempt.key_id,
        &attempt.source_id,
        attempt.provider_revision,
        &attempt.model_id,
        text.wire,
        wire,
    ))
    .ok()?;
    let context = AdapterRequestContext {
        client_wire_api: text.wire,
        request: &request,
        model: &text.model,
        stream: text.stream,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: CacheWriteTtl::Provider,
        previous,
        response_scope: &scope,
        response_id_seed: &attempt.attempt_id,
    };
    let mut prepared = if preserve_native {
        PreparedAdapterRequest::interaction_replay(context)
    } else {
        adapter.prepare_request(context)
    }
    .ok()?;
    if !preserve_native {
        let PreparedAdapterRequest::Translated { request } = &mut prepared else {
            return None;
        };
        // No converted profile qualifies public reasoning. The next tool turn
        // can still need the supplier's exact private blocks or Chat reasoning.
        request.restrict_to_text_and_tools();
    }
    let payload = prepared.upstream_body();
    // Gemini binds the model and streaming action in the RPC, not the body.
    let bounded = match wire {
        WireApi::Responses => {
            payload["model"] == text.model
                && payload["max_output_tokens"] == text.max_output_tokens
                && payload["stream"].as_bool().unwrap_or(false) == text.stream
                && payload["store"] == false
                && payload.get("previous_response_id").is_none()
                && payload.get("conversation").is_none()
        }
        WireApi::ChatCompletions => {
            payload["model"] == text.model
                && payload["max_completion_tokens"] == text.max_output_tokens
                && payload["stream"].as_bool().unwrap_or(false) == text.stream
                && (!text.stream || payload["stream_options"]["include_usage"] == true)
        }
        WireApi::Messages => {
            payload["model"] == text.model
                && payload["max_tokens"] == text.max_output_tokens
                && payload["stream"].as_bool().unwrap_or(false) == text.stream
        }
        WireApi::Gemini => {
            payload["generationConfig"]["maxOutputTokens"] == text.max_output_tokens
                && payload["contents"].is_array()
                && payload.get("model").is_none()
                && payload.get("stream").is_none()
                && payload.get("continuationToken").is_none()
        }
        WireApi::GeminiInteractions => {
            payload["model"] == text.model
                && payload["generation_config"]["max_output_tokens"] == text.max_output_tokens
                && payload["stream"].as_bool().unwrap_or(false) == text.stream
                && payload["input"].is_array()
                && payload["store"] == false
                && [
                    "agent",
                    "background",
                    "previous_interaction_id",
                    "continuation_token",
                ]
                .iter()
                .all(|field| payload.get(*field).is_none())
        }
    };
    if prepared.is_passthrough() || !bounded {
        return None;
    }
    let bytes = if preserve_native {
        // On the native wire the host owns only omitted history, not
        // generation settings, the schema, or the client's initial input.
        let mut native = request;
        if text.tool_history {
            native["input"] = payload["input"].clone();
        }
        serde_json::to_vec(&native).ok()?
    } else {
        serde_json::to_vec(payload).ok()?
    };
    let keep = text
        .http_features()
        .contains(&crate::ProtocolFeature::FunctionTools);
    (bytes.len() <= attempt.max_input_bytes.min(HOSTED_TEXT_BODY_BYTES)).then_some((
        bytes,
        Prepared {
            request: prepared,
            binding: binding.filter(|_| keep),
            function_tools: keep,
            preserve_native,
        },
    ))
}

pub(super) fn translate(
    prepared: Prepared,
    value: &Value,
    attempt: &HostedAttempt,
) -> Option<(Value, Option<Box<HostedConversionCommit>>)> {
    let AdapterResponse::Translated(reply) = prepared.request.translate_response(value).ok()??;
    let body = reply.response_body;
    let model = if attempt.wire_api == WireApi::Gemini {
        &body["modelVersion"]
    } else {
        &body["model"]
    };
    if model != &attempt.model_id || serde_json::to_vec(&body).ok()?.len() > MAX_REPLY_BYTES {
        return None;
    }
    let commit =
        HostedConversionCommit::new(prepared.binding, reply.response_id, reply.continuation);
    Some((
        if prepared.preserve_native {
            value.clone()
        } else {
            body
        },
        commit,
    ))
}
