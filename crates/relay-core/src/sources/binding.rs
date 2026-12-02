use super::{CacheWriteTtl, WireApi};
use crate::{Error, MessagesReasoningMode, Result, SourceAdapter, UpstreamProtocol};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
/// Associates a client-facing wire contract, an explicit adapter, and the
/// models that are known to work through that route.
///
/// `Native` keeps the client and upstream contracts equal. A bridge changes the
/// upstream contract only when it is explicitly selected and validated.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProtocolBinding {
    pub wire_api: WireApi,
    #[serde(default)]
    pub adapter: SourceAdapter,
    #[serde(default)]
    pub reasoning_mode: MessagesReasoningMode,
    #[serde(default)]
    #[serde(skip_serializing_if = "CacheWriteTtl::is_provider")]
    pub cache_write_ttl: CacheWriteTtl,
    #[serde(default)]
    pub model_ids: Vec<String>,
}

/// Stable in-memory identity for one source connector route.
///
/// A source can expose more than one Responses-facing route when the models
/// behind those routes require different upstream contracts. The adapter is
/// part of the identity: `responses/native` and
/// `responses/responses_to_messages` are distinct routes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SourceProtocolBindingKey {
    pub wire_api: WireApi,
    pub adapter: SourceAdapter,
}

impl SourceProtocolBinding {
    pub fn legacy(wire_api: WireApi, models: &[String]) -> Self {
        Self {
            wire_api,
            adapter: SourceAdapter::Native,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: CacheWriteTtl::Provider,
            model_ids: models.to_vec(),
        }
    }

    pub const fn key(&self) -> SourceProtocolBindingKey {
        SourceProtocolBindingKey {
            wire_api: self.wire_api,
            adapter: self.adapter,
        }
    }

    pub(crate) const fn upstream_protocol(&self) -> UpstreamProtocol {
        self.adapter.upstream_protocol(self.wire_api)
    }

    pub(crate) fn canonical_model(&self, model: &str) -> Option<&str> {
        self.model_ids
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(model))
            .map(String::as_str)
    }

    /// Whether this route can carry a Responses reasoning effort to its
    /// upstream contract. Native routes preserve provider-defined values;
    /// bridges are limited to their explicit translation mode.
    pub fn supports_reasoning_effort(&self, effort: &str) -> bool {
        self.adapter
            .supports_reasoning_effort(self.reasoning_mode, effort)
    }
}

/// Keep source order and spelling when projecting resolved routes. Bindings
/// alone do not add models to the configured catalog.
pub(crate) fn models_from_resolved_bindings(
    models: &[String],
    bindings: &[SourceProtocolBinding],
    client: Option<WireApi>,
) -> Vec<String> {
    let keys = bindings
        .iter()
        .filter(|binding| client.is_none_or(|wire| binding.wire_api == wire))
        .flat_map(|binding| &binding.model_ids)
        .map(|model| crate::model_id_key(model))
        .collect::<HashSet<_>>();
    catalog_models_with_route(models, |key| keys.contains(key))
}

pub(crate) fn catalog_models_with_route(
    models: &[String],
    has_route_key: impl Fn(&str) -> bool,
) -> Vec<String> {
    crate::normalize_model_ids(
        models
            .iter()
            .filter(|model| has_route_key(&crate::model_id_key(model))),
    )
}

/// Normalizes source protocol bindings while keeping the source-provided
/// model order.
///
/// A legacy source has one implicit binding and therefore still expands an
/// empty model list to the source catalog. For an explicitly mixed source an
/// empty list means that the route has not been verified yet. Expanding it to
/// every source model would make an unknown route look usable, so the binding
/// stays empty until discovery fills it.
pub fn normalize_source_protocol_bindings(
    bindings: Vec<SourceProtocolBinding>,
    fallback_wire_api: WireApi,
    models: &[String],
) -> Result<Vec<SourceProtocolBinding>> {
    let models = crate::catalog::normalize_model_ids(models);
    let known_models = models
        .iter()
        .map(|model| crate::model_id_key(model))
        .collect::<HashSet<_>>();
    let bindings = if bindings.is_empty() {
        vec![SourceProtocolBinding::legacy(fallback_wire_api, &models)]
    } else {
        bindings
    };
    let mut seen_routes = BTreeSet::new();
    let mut normalized = Vec::with_capacity(bindings.len());

    let expand_empty_models = bindings.len() == 1 && bindings[0].adapter.is_passthrough();
    for binding in bindings {
        // Source bindings select only an upstream protocol adapter. Reasoning
        // availability belongs to the pool's model rule; the Messages bridge
        // always uses its single technical translation path. Ignore legacy
        // source-level values while normalizing persisted records. Both
        // bridge adapters have an explicit local translation policy; native
        // routes stay opaque and therefore do not advertise a synthetic mode.
        let reasoning_mode = if !binding.adapter.is_passthrough() {
            MessagesReasoningMode::Adaptive
        } else {
            MessagesReasoningMode::Disabled
        };
        binding
            .adapter
            .validate(binding.wire_api, reasoning_mode)
            .map_err(|error| {
                Error::Validation(format!(
                    "source protocol binding is invalid: {}",
                    error.message()
                ))
            })?;
        if binding.cache_write_ttl != CacheWriteTtl::Provider
            && binding.upstream_protocol() != UpstreamProtocol::Messages
        {
            return Err(Error::Validation(
                "cache write TTL requires a Messages upstream route".to_string(),
            ));
        }
        if !seen_routes.insert(binding.key()) {
            return Err(Error::Validation(
                "each client protocol and adapter route may be configured only once".to_string(),
            ));
        }
        let mut model_ids = crate::catalog::normalize_model_ids(binding.model_ids);
        if model_ids.is_empty() && expand_empty_models {
            model_ids = models.clone();
        }
        if !known_models.is_empty()
            && model_ids
                .iter()
                .any(|model| !known_models.contains(&crate::model_id_key(model)))
        {
            return Err(Error::Validation(
                "source protocol binding references a model not exposed by the source".to_string(),
            ));
        }
        normalized.push(SourceProtocolBinding {
            wire_api: binding.wire_api,
            adapter: binding.adapter,
            reasoning_mode,
            cache_write_ttl: binding.cache_write_ttl,
            model_ids,
        });
    }

    Ok(normalized)
}

/// Models whose resolved route speaks Anthropic Messages upstream.
pub fn cache_write_model_ids(bindings: &[SourceProtocolBinding]) -> BTreeSet<String> {
    bindings
        .iter()
        .filter(|binding| binding.upstream_protocol() == UpstreamProtocol::Messages)
        .flat_map(|binding| &binding.model_ids)
        .map(|model| crate::model_id_key(model))
        .collect()
}
