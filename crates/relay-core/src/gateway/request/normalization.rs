use crate::{
    AdapterError, GatewayRuntime, WireApi,
    runtime::{DefaultServiceTier, ExecutorRoute},
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

mod schema;
mod shape;
pub(in crate::gateway) use shape::coerce_responses_input_array;
use shape::normalize_account_request_common;

const CODEX_TOOL_CONST_UNION_THRESHOLD: usize = 8;

/// Managed account transports accept cache keys, unlike arbitrary API sources.
/// Keep a missing client key stable per local key, model and identified context.
pub(in crate::gateway) fn apply_account_prompt_cache_key(
    fields: &mut Map<String, Value>,
    local_key_id: &str,
    model: &str,
    client_context_id: Option<&str>,
) {
    if fields.contains_key("prompt_cache_key") {
        return;
    }
    let Some(context) = client_context_id.filter(|context| !context.is_empty()) else {
        return;
    };
    let mut digest = Sha256::new();
    digest.update(b"relay-prompt-cache-v1");
    for part in [local_key_id, model, context] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    fields.insert(
        "prompt_cache_key".into(),
        Value::String(format!("relay_{}", hex::encode(digest.finalize()))),
    );
}

/// Owns the service-tier field for one routed request.
///
/// Managed Codex requests prefer an explicit native speed selection over the
/// pool default. Every retry preserves that selection, independently of source
/// declarations. Generic client values such as `flex` remain opaque.
#[derive(Clone, Debug)]
pub(in crate::gateway) struct ServiceTierPolicy {
    owner: ServiceTierOwner,
    client_tier: Option<Value>,
    pool_default: DefaultServiceTier,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServiceTierOwner {
    Client,
    Pool,
}

impl ServiceTierPolicy {
    pub(in crate::gateway) fn client_owned(request: &Value) -> Self {
        Self {
            owner: ServiceTierOwner::Client,
            client_tier: request
                .as_object()
                .and_then(|request_fields| request_fields.get("service_tier"))
                .cloned(),
            pool_default: DefaultServiceTier::Standard,
        }
    }

    pub(in crate::gateway) fn pool_owned(request: &Value) -> Self {
        Self {
            owner: ServiceTierOwner::Pool,
            ..Self::client_owned(request)
        }
    }

    /// Capture the preference once after model resolution. The key's configured
    /// transports may narrow the reference modes; health and retries do not
    /// change the captured selection.
    pub(in crate::gateway) fn capture_pool_default(
        &mut self,
        runtime: &GatewayRuntime,
        model: &str,
        supported: &[DefaultServiceTier],
    ) {
        if self.owner == ServiceTierOwner::Pool && self.client_tier.is_none() {
            let preferred = runtime.model_effective_service_tier(model);
            self.pool_default = if supported.contains(&preferred) {
                preferred
            } else {
                DefaultServiceTier::Standard
            };
        }
    }

    pub(in crate::gateway) fn selected_tier(&self) -> DefaultServiceTier {
        self.client_tier.as_ref().map_or_else(
            || self.pool_default,
            |tier| DefaultServiceTier::from_storage_value(tier.as_str().unwrap_or_default()),
        )
    }

    pub(in crate::gateway) fn validate_route(
        &self,
        route: &ExecutorRoute,
    ) -> Result<DefaultServiceTier, AdapterError> {
        let selected = self.selected_tier();
        if !GatewayRuntime::route_supports_service_tier(route, selected) {
            return Err(AdapterError::parameter_unsupported_for("service_tier"));
        }
        Ok(selected)
    }

    /// Record the effective tier on the attempt, returning the selection for admission.
    pub(in crate::gateway) fn prepare_route(
        &self,
        request: &mut Value,
        route: &mut ExecutorRoute,
    ) -> Result<DefaultServiceTier, AdapterError> {
        let selected = self.validate_route(route)?;
        let wire_api = route.client_wire_api;
        self.prepare_for_candidate(request, selected, wire_api);
        route.service_tier = self.effective_tier(request, selected, wire_api);
        Ok(selected)
    }

    /// Basis Points accepts an omitted tier and the ordinary `auto`, `default`,
    /// and `standard` labels. Any other explicit client value, including Fast,
    /// is a speed the transport cannot carry.
    pub(in crate::gateway) fn rejects_basis_points_client_speed(&self) -> bool {
        let Some(tier) = self.client_tier.as_ref() else {
            return false;
        };
        let Some(name) = tier.as_str() else {
            return true;
        };
        !matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "auto" | "default" | "standard"
        )
    }

    pub(in crate::gateway) fn prepare_for_candidate(
        &self,
        request: &mut Value,
        default: DefaultServiceTier,
        wire_api: WireApi,
    ) {
        // Restore the original client selection before each attempt. Pool
        // defaults apply only when the client did not choose a tier.
        let fields = request
            .as_object_mut()
            .expect("request object was validated before routing");
        fields.remove("service_tier");
        if let Some(client_tier) = self.client_tier.as_ref() {
            fields.insert("service_tier".to_string(), client_tier.clone());
        } else if self.owner == ServiceTierOwner::Pool && wire_api != WireApi::Messages {
            apply_default_service_tier_if_missing(request, default);
        }
    }

    pub(in crate::gateway) fn effective_tier(
        &self,
        request: &Value,
        default: DefaultServiceTier,
        wire_api: WireApi,
    ) -> DefaultServiceTier {
        if self.owner == ServiceTierOwner::Pool && wire_api == WireApi::Messages {
            return default;
        }
        if wire_api != WireApi::Messages {
            request_service_tier(request)
        } else {
            DefaultServiceTier::Standard
        }
    }
}

pub(in crate::gateway) fn request_service_tier(request: &Value) -> DefaultServiceTier {
    DefaultServiceTier::from_storage_value(
        request
            .get("service_tier")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
}

/// Apply the pool's speed setting after the request owner has removed any tier
/// it does not control.
///
/// `priority` is the upstream OpenAI spelling for Fast. Standard deliberately
/// remains implicit, matching native Codex behavior and preserving
/// arbitrary client-owned values such as `flex`.
pub(in crate::gateway) fn apply_default_service_tier_if_missing(
    request: &mut Value,
    default: DefaultServiceTier,
) {
    let Some(request_fields) = request.as_object_mut() else {
        return;
    };
    if request_fields.contains_key("service_tier") {
        return;
    }
    let Some(service_tier) = default.openai_speed_override() else {
        return;
    };
    request_fields.insert(
        "service_tier".to_string(),
        Value::String(service_tier.to_string()),
    );
}

pub(in crate::gateway) fn normalize_account_request(
    request_fields: &mut Map<String, Value>,
    responses_lite: bool,
) {
    // This transport normalization preserves native account settings. The
    // request execution layer applies Relay's pool speed policy later, while
    // Responses Lite alone requires `context=all_turns` here.
    request_fields.insert("store".to_string(), Value::Bool(false));
    request_fields.insert("stream".to_string(), Value::Bool(true));
    normalize_account_request_common(request_fields, responses_lite);
}

/// Normalize the legacy non-streaming account compaction contract.
///
/// Unlike a regular Responses request, `/responses/compact` does not accept
/// the streaming transport controls or generation output limit used by the
/// normal account path. Remove them even when supplied explicitly; otherwise a
/// request can pass local validation and still be rejected by the account
/// endpoint. All other request fields remain client-owned so newly introduced
/// Codex options are not silently discarded.
pub(in crate::gateway) fn normalize_compact_account_request(
    request_fields: &mut Map<String, Value>,
    responses_lite: bool,
) {
    request_fields.remove("store");
    request_fields.remove("stream");
    request_fields.remove("max_output_tokens");
    normalize_account_request_common(request_fields, responses_lite);
}

pub(in crate::gateway) use shape::validate_responses_lite_parallel_tool_calls;

#[cfg(test)]
mod tests;
