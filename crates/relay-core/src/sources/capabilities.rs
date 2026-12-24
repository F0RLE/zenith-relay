use super::{SourceProtocolBinding, WireApi};
use crate::{CacheWriteTtl, MessagesReasoningMode, Result, SourceAdapter};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Declared,
    Confirmed,
    Unsupported,
    #[default]
    Unknown,
}

impl CapabilityStatus {
    pub const fn available(self) -> bool {
        matches!(self, Self::Declared | Self::Confirmed)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityOrigin {
    Catalog,
    ServiceProfile,
    EndpointUrl,
    Manual,
    GenerationProbe,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolFeature {
    Text,
    Streaming,
    Images,
    /// Inputs beyond text/image, or output beyond text.
    OtherModalities,
    FunctionTools,
    ToolChoice,
    /// A single turn can request independent calls with distinct IDs.
    ParallelToolCalls,
    StructuredOutput,
    Reasoning,
    InterleavedSystem,
    MessageThreads,
    /// Messages custom client search results, not provider-hosted search.
    ToolReferences,
}

impl ProtocolFeature {
    pub const ALL: [Self; 12] = [
        Self::Text,
        Self::Streaming,
        Self::Images,
        Self::OtherModalities,
        Self::FunctionTools,
        Self::ToolChoice,
        Self::ParallelToolCalls,
        Self::StructuredOutput,
        Self::Reasoning,
        Self::InterleavedSystem,
        Self::MessageThreads,
        Self::ToolReferences,
    ];
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpointCapability {
    pub model_id: String,
    pub upstream_wire_api: WireApi,
    pub status: CapabilityStatus,
    pub origin: CapabilityOrigin,
    pub checked_at_ms: u64,
    #[serde(default)]
    pub features: BTreeMap<ProtocolFeature, CapabilityStatus>,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    /// Numeric restrictions for this exact source/model endpoint only.
    #[serde(default, skip_serializing_if = "ModelTokenLimits::is_empty")]
    pub token_limits: ModelTokenLimits,
    /// An explicit route list may narrow reference modes. None leaves the
    /// model reference in charge; a present empty list permits Standard only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tiers: Option<Vec<crate::DefaultServiceTier>>,
}

impl ModelEndpointCapability {
    /// Catalog facts narrow an endpoint; they do not by themselves grant it.
    pub(crate) fn catalog_observation(id: &str, wire: WireApi, now: u64) -> Self {
        Self {
            model_id: id.strip_prefix("models/").unwrap_or(id).to_owned(),
            upstream_wire_api: wire,
            status: CapabilityStatus::Unknown,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: now,
            features: Default::default(),
            reasoning_efforts: Vec::new(),
            token_limits: ModelTokenLimits::default(),
            service_tiers: None,
        }
    }

    /// Exact source/model declarations and configured endpoints take priority
    /// over manufacturer hints. Host profiles and probes do not establish this.
    pub(crate) fn explicitly_declares_endpoint(&self) -> bool {
        self.status.available()
            && matches!(
                self.origin,
                CapabilityOrigin::Catalog
                    | CapabilityOrigin::Manual
                    | CapabilityOrigin::EndpointUrl
            )
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProtocolConfig {
    /// Incremented whenever the address or credential changes. Probe results
    /// are applied only to the revision they actually tested.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub capabilities: Vec<ModelEndpointCapability>,
    #[serde(default)]
    pub endpoint_hint: Option<WireApi>,
    /// A grant may expose a strict subset of the same host's metered API.
    /// This can only narrow routes; KeyAccess independently validates them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_protocols: Option<Vec<WireApi>>,
    /// Operator-selected physical protocols by reference publisher. An absent group is automatic.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub group_overrides: BTreeMap<String, WireApi>,
}

mod catalog;
mod config;
mod limits;
pub(crate) use catalog::catalog_capabilities;
pub use config::{SourceProtocolResolution, SourceProtocolSnapshot};
pub use limits::ModelTokenLimits;
pub fn endpoint_url_protocol(base_url: &str) -> Option<WireApi> {
    let url = url::Url::parse(base_url).ok()?;
    let path = url.path().trim_end_matches('/');
    if path.ends_with("/interactions") {
        Some(WireApi::GeminiInteractions)
    } else if path.ends_with("/responses") {
        Some(WireApi::Responses)
    } else if path.ends_with("/chat/completions") {
        Some(WireApi::ChatCompletions)
    } else if path.ends_with("/messages") {
        Some(WireApi::Messages)
    } else if path.ends_with(":generateContent") || path.ends_with(":streamGenerateContent") {
        Some(WireApi::Gemini)
    } else if url.scheme() == "https" && url.port_or_known_default() == Some(443) {
        super::services::Service::from_host(url.host_str()?)?.protocol_root(&url)
    } else {
        None
    }
}

/// Published service defaults are declarations, never successful probes.
/// Match exact hosts to avoid interpreting lookalike domains as trusted profiles.
pub fn service_protocol(base_url: &str) -> Option<WireApi> {
    let url = url::Url::parse(base_url).ok()?;
    super::services::Service::from_host(url.host_str()?)?.protocol(&url)
}

pub(super) fn service_protocols(base_url: &str) -> Vec<WireApi> {
    let Ok(url) = url::Url::parse(base_url) else {
        return Vec::new();
    };
    url.host_str()
        .and_then(super::services::Service::from_host)
        .map(|service| service.protocols(&url))
        .unwrap_or_default()
}

pub(super) fn endpoint_type(endpoint_type_text: &str) -> Option<WireApi> {
    match endpoint_type_text {
        "openai-response" | "responses" | "/responses" | "/v1/responses" | "/api/v1/responses" => {
            Some(WireApi::Responses)
        }
        "openai"
        | "chat_completions"
        | "chat.completions"
        | "/chat/completions"
        | "/v1/chat/completions"
        | "/api/v1/chat/completions" => Some(WireApi::ChatCompletions),
        "anthropic" | "messages" | "/v1/messages" | "/api/v1/messages" => Some(WireApi::Messages),
        "gemini" | "generateContent" | "streamGenerateContent" => Some(WireApi::Gemini),
        "gemini_interactions"
        | "interactions"
        | "/v1/interactions"
        | "/v1beta/interactions"
        | "/api/v1/interactions"
        | "/api/v1beta/interactions" => Some(WireApi::GeminiInteractions),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
