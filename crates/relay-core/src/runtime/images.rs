pub use crate::providers::chatgpt::images::{
    AccountPoolCatalog, BPS_IMAGES_ENABLED, CODEX_IMAGE_MODELS, IMAGE_API_MODEL,
    ImageGenerationRestriction, account_image_models, account_image_restriction,
    account_images_available, is_image_model_id,
};
use crate::{Error, Result, is_valid_model_id};

impl super::GatewayRuntime {
    pub(crate) fn unavailable_account_images(
        &self,
        key: &super::AuthenticatedKey,
        requested: &str,
        protocols: &[crate::WireApi],
    ) -> Option<ImageGenerationRestriction> {
        let model = self.resolve_model(key, requested)?;
        if !crate::is_valid_model_id(&model) || !is_image_model_id(&model) {
            return None;
        }
        let scope = key.scope_snapshot();
        // Credential/plan guards precede the scheduler lock during updates.
        let restrictions = self
            .account_state
            .executors
            .iter()
            .filter_map(|(id, account)| {
                let plan = crate::poison::read(&account.subscription_plan_type);
                account
                    .transport()
                    .image_restriction(plan.as_deref())
                    .map(|restriction| (id, restriction))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        self.lock_scheduler().candidates().find_map(|candidate| {
            if !candidate.is_discovery_visible(&scope)
                || !candidate.supports_protocol(&model, protocols)
                || !candidate.model_rules.allows(&model)
                || !scope.model_rules.allows(&model)
            {
                return None;
            }
            restrictions.get(&candidate.id).copied()
        })
    }

    pub(crate) fn resolve_image_model(
        &self,
        key: &super::AuthenticatedKey,
        requested: &str,
        protocols: &[crate::WireApi],
        now_ms: u64,
    ) -> Option<String> {
        if let Some(model) = self.resolve_visible_model(key, requested, protocols, now_ms) {
            return Some(model);
        }
        let model = self.resolve_model(key, requested)?;
        if !crate::is_valid_model_id(&model) || !is_image_model_id(&model) {
            return None;
        }
        let scope = key.scope_snapshot();
        self.lock_scheduler()
            .candidates()
            .any(|candidate| {
                candidate.native_images && candidate.is_catalog_visible(&model, protocols, &scope)
            })
            .then_some(model)
    }
}

/// Preserve import compatibility; native Images no longer selects a text model.
pub fn normalize_image_base_model(model_id: Option<String>) -> Result<Option<String>> {
    let Some(model_id) = model_id else {
        return Ok(None);
    };
    let model_id = model_id.trim();
    if model_id.is_empty() || model_id.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    if !is_valid_model_id(model_id) {
        return Err(Error::Validation(
            "image base model id is invalid".to_string(),
        ));
    }
    Ok(Some(model_id.to_string()))
}
