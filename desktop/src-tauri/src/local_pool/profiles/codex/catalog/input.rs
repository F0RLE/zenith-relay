use super::{MAX_MODEL_CATALOG_BYTES, model_slug};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use zenith_relay_core::{
    ModelTokenLimits, catalog::ModelContextPolicy, decode_codex_model_alias, model_id_key,
    model_metadata::ModelMetadataCatalog,
};

pub(super) const MAX_CATALOG_MODELS: usize = 4_096;

/// In-memory catalog shared by the local gateway and direct API profiles.
#[cfg_attr(test, derive(Debug))]
#[derive(Default)]
pub(crate) struct CodexCatalog {
    pub(in crate::local_pool) models: Vec<Value>,
    pub(in crate::local_pool) token_limits: BTreeMap<String, ModelTokenLimits>,
    pub(in crate::local_pool::profiles::codex) pool_projected: bool,
    pub(in crate::local_pool::profiles::codex) context_policies:
        Option<BTreeMap<String, ModelContextPolicy>>,
}

impl CodexCatalog {
    pub(in crate::local_pool) fn from_gateway_response(content: &[u8]) -> Result<Self> {
        let invalid = || {
            LocalPoolError::new(
                ErrorCode::GatewayUnavailable,
                "pool returned an invalid model catalog",
            )
        };
        let document = zenith_relay_core::bounded_json::from_slice_with_limit::<
            Value,
            MAX_MODEL_CATALOG_BYTES,
        >(content)
        .map_err(|_| invalid())?;
        let mut catalog = Self::from_document(document, invalid)?;
        catalog.pool_projected = true;
        Ok(catalog)
    }

    fn from_document(
        mut document: Value,
        invalid: impl FnOnce() -> LocalPoolError,
    ) -> Result<Self> {
        let models = take_models(&mut document).ok_or_else(invalid)?;
        if models.len() > MAX_CATALOG_MODELS {
            return Err(no_usable_models());
        }
        let reported = document.get("relay_context_limits");
        let mut token_limits = BTreeMap::new();
        for row in &models {
            let Some(slug) = model_slug(row) else {
                continue;
            };
            let model = decode_codex_model_alias(slug);
            let key = model_id_key(model.as_deref().unwrap_or(slug));
            if let Some(limits) = reported.and_then(|reported| reported.get(&key)) {
                let limits =
                    ModelTokenLimits::deserialize(limits).map_err(LocalPoolError::invalid_state)?;
                token_limits.insert(key, limits);
            }
        }
        Ok(Self {
            models,
            token_limits,
            pool_projected: false,
            context_policies: None,
        })
    }

    pub(in crate::local_pool) fn apply_context_policy(
        &mut self,
        policies: BTreeMap<String, ModelContextPolicy>,
        metadata: &ModelMetadataCatalog,
    ) {
        self.token_limits = self
            .models
            .iter()
            .filter_map(|row| {
                let slug = model_slug(row)?;
                let decoded = decode_codex_model_alias(slug);
                let model = decoded.as_deref().unwrap_or(slug);
                let key = model_id_key(model);
                let scope = self.token_limits.get(&key).copied().unwrap_or_default();
                let mut capabilities = metadata.capabilities_for(model);
                scope.constrain(&mut capabilities);
                let limits = ModelTokenLimits {
                    // Reference limits cannot create a native conversation window.
                    context: row
                        .get("max_context_window")
                        .and_then(Value::as_u64)
                        .into_iter()
                        .chain(scope.context)
                        .min(),
                    input: capabilities.input_limit,
                    output: capabilities.output_limit,
                };
                Some((key, limits))
            })
            .collect();
        self.context_policies = Some(policies);
    }

    #[cfg(test)]
    pub(in crate::local_pool::profiles::codex) fn from_fixture_json(catalog: &str) -> Result<Self> {
        let document: Value = zenith_relay_core::bounded_json::from_str(catalog)
            .map_err(LocalPoolError::invalid_state)?;
        let policies = document
            .get("relay_model_context_policies")
            .map(BTreeMap::deserialize)
            .transpose()
            .map_err(LocalPoolError::invalid_state)?;
        let mut catalog = Self::from_document(document, no_usable_models)?;
        catalog.context_policies = policies;
        Ok(catalog)
    }
}

pub(super) fn take_models(document: &mut Value) -> Option<Vec<Value>> {
    Some(std::mem::take(document.get_mut("models")?.as_array_mut()?))
}

pub(super) fn no_usable_models() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::InvalidState,
        "ChatGPT model catalog has no usable models",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn context_uses_exact_route_limits_without_inventing_native_windows() {
        let alias = zenith_relay_core::codex_model_alias("vendor/synthetic");
        let metadata = ModelMetadataCatalog::from_models_dev_json(
            r#"{"synthetic":{"limit":{"context":100000,"input":90000,"output":10000}}}"#,
        )
        .unwrap();
        let response = json!({
            "models": [
                {"slug":alias,"max_context_window":3000},
                {"slug":"synthetic"},
                {"slug":"vendor/generous","max_context_window":2000},
            ],
            "relay_context_limits": {
                "vendor/synthetic":{"context":2000,"input":1800,"output":200},
                "vendor/generous":{"context":1000000,"input":1000000,"output":1000000},
                "unrelated":{"input":"ignored"},
            },
            "relay_model_context_policies": {"ignored":"not a valid policy"},
        });
        let mut catalog =
            CodexCatalog::from_gateway_response(&serde_json::to_vec(&response).unwrap()).unwrap();
        assert!(catalog.context_policies.is_none());
        let policies = BTreeMap::from([("vendor/synthetic".into(), ModelContextPolicy::Extended)]);
        catalog.apply_context_policy(policies.clone(), &metadata);
        assert_eq!(catalog.context_policies, Some(policies));
        assert_eq!(
            catalog.token_limits["vendor/synthetic"],
            ModelTokenLimits {
                context: Some(2000),
                input: Some(1800),
                output: Some(200),
            }
        );
        assert_eq!(catalog.token_limits["synthetic"].context, None);
        assert_eq!(catalog.token_limits["synthetic"].input, Some(90000));
        assert_eq!(catalog.token_limits["vendor/generous"].context, Some(2000));
        assert!(!catalog.token_limits.contains_key("unrelated"));
    }
}
