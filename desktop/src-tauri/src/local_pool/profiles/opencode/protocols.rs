use super::*;

mod merge;
use merge::{existing_protocol, merge_groups, provider_with_models};
use std::collections::BTreeMap;

pub(super) const WS_PACKAGE: &str = "@opencode/ai/providers/openai/responses";

pub(super) const GROUPS: [(WireApi, &str, &str); 4] = [
    (
        WireApi::Responses,
        PROVIDER_ID,
        "@opencode/ai/providers/openai-compatible/responses",
    ),
    (
        WireApi::ChatCompletions,
        "zenith-relay-chat",
        "@opencode/ai/providers/openai-compatible",
    ),
    (
        WireApi::Messages,
        "zenith-relay-messages",
        "@opencode/ai/providers/anthropic-compatible",
    ),
    (
        WireApi::Gemini,
        "zenith-relay-gemini",
        "@opencode/ai/providers/google",
    ),
];

pub(in crate::local_pool::profiles) fn supports_sdk(protocol: WireApi) -> bool {
    GROUPS
        .iter()
        .any(|(supported, _, _)| *supported == protocol)
}

pub(super) fn managed_id(provider_id: &str) -> bool {
    GROUPS
        .iter()
        .any(|(_, candidate_provider_id, _)| provider_id == *candidate_provider_id)
}

pub(super) fn model_selection(value: &Value) -> Option<(&str, &str)> {
    let (provider, model) = if let Some(text) = value.as_str() {
        let (provider, model) = text.split_once('/')?;
        (provider, model.split_once('#').map_or(model, |(id, _)| id))
    } else {
        (
            value.get("providerID")?.as_str()?,
            value.get("model")?.as_str()?,
        )
    };
    (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
}

pub(super) fn managed_model(value: &Value) -> bool {
    model_selection(value).is_some_and(|(provider, _)| managed_id(provider))
}

fn supports(model: &ModelSummary, protocol: WireApi) -> bool {
    model
        .protocol_routes
        .iter()
        .any(|route| route.client_wire_api == protocol && route.supports_streaming())
}

/// The client protocol reaches the provider without a bridge.
fn native(model: &ModelSummary, protocol: WireApi) -> bool {
    model.protocol_routes.iter().any(|route| {
        route.client_wire_api == protocol
            && route.upstream_wire_api == protocol
            && route.supports_streaming()
    })
}

pub(super) fn preferred(model: &ModelSummary) -> WireApi {
    WireApi::ALL
        .into_iter()
        .filter(|protocol| supports_sdk(*protocol))
        .find(|protocol| native(model, *protocol))
        .or_else(|| {
            WireApi::ALL
                .into_iter()
                .filter(|protocol| supports_sdk(*protocol))
                .find(|protocol| supports(model, *protocol))
        })
        .unwrap_or(WireApi::Responses)
}

pub(super) fn base_url(base: &str, protocol: WireApi) -> Result<String, LocalPoolError> {
    let mut url = url::Url::parse(base)
        .map_err(|_| LocalPoolError::invalid_state("invalid provider address"))?;
    if protocol == WireApi::Gemini {
        let path = url.path().trim_end_matches('/');
        let prefix = path
            .strip_suffix("/v1")
            .or_else(|| path.strip_suffix("/v1beta"))
            .unwrap_or(path);
        url.set_path(&format!("{prefix}/v1beta"));
    }
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

pub(super) fn provider(
    base: &str,
    secret: &str,
    models: &[ModelSummary],
    protocol: WireApi,
) -> Result<Value, LocalPoolError> {
    provider_with_models(
        base,
        secret,
        model_config_for_protocol(models, protocol),
        protocol,
    )
}

// OpenCode selects a channel for the entire provider. The compatible Responses
// package is HTTP-only even if settings.transport requests WebSocket.
fn configure_responses_transport(
    provider: &mut Value,
    models: &[ModelSummary],
    transport: OpenCodeTransport,
) {
    let websocket = !models.is_empty()
        && match transport {
            OpenCodeTransport::Auto => models.iter().all(|model| native(model, WireApi::Responses)),
            OpenCodeTransport::Websocket => true,
            OpenCodeTransport::Http => false,
        };
    if websocket {
        provider["package"] = WS_PACKAGE.into();
    }
    provider["settings"]["transport"] = if websocket { "websocket" } else { "http" }.into();
}

mod apply;

pub(in crate::local_pool::profiles::opencode) use apply::{apply, apply_source};
#[cfg(test)]
mod tests;
