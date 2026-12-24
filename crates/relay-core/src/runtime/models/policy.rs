use crate::runtime::{GatewayRuntime, GatewayRuntimeOptions};
use crate::{
    DefaultServiceTier, Error, ModelContextPolicy, ModelRegistry, Result, model_id_key,
    normalize_model_context_policies, normalize_model_ids,
    normalize_model_reasoning_allowed_levels, normalize_model_service_tier_overrides, poison,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem::take,
    sync::{Arc, Mutex, RwLock},
};

/// Editable model policy shares an owner with the registry, not a lock.
/// Keep the visibility handle stable for active candidate leases.
pub(in crate::runtime) struct RuntimeModelState {
    pub(in crate::runtime) profiles: RwLock<crate::model_metadata::rules::ModelRulesMap>,
    pub(in crate::runtime) registry: Mutex<ModelRegistry>,
    pub(in crate::runtime) hidden_models: Arc<RwLock<BTreeSet<String>>>,
    pub(in crate::runtime) reasoning_allowed_levels: Mutex<BTreeMap<String, Vec<String>>>,
    pub(in crate::runtime) context_policies: Mutex<BTreeMap<String, ModelContextPolicy>>,
    pub(in crate::runtime) service_tier_overrides: Mutex<BTreeMap<String, DefaultServiceTier>>,
    pub(in crate::runtime) display_order: Mutex<Vec<String>>,
}

impl RuntimeModelState {
    pub(in crate::runtime) fn from_options(options: &mut GatewayRuntimeOptions) -> Result<Self> {
        let reasoning_allowed_levels = normalize_model_reasoning_allowed_levels(take(
            &mut options.model_reasoning_allowed_levels,
        ))
        .map_err(policy_error)?;
        let context_policies =
            normalize_model_context_policies(take(&mut options.model_context_policies))
                .map_err(policy_error)?;
        let service_tier_overrides =
            normalize_model_service_tier_overrides(take(&mut options.model_service_tier_overrides))
                .map_err(policy_error)?;
        let hidden_models = hidden_model_keys(take(&mut options.hidden_models));
        Ok(Self {
            profiles: RwLock::default(),
            registry: Mutex::default(),
            hidden_models: Arc::new(RwLock::new(hidden_models)),
            reasoning_allowed_levels: Mutex::new(reasoning_allowed_levels),
            context_policies: Mutex::new(context_policies),
            service_tier_overrides: Mutex::new(service_tier_overrides),
            display_order: Mutex::new(normalize_model_ids(take(&mut options.model_display_order))),
        })
    }
}

impl GatewayRuntime {
    pub fn set_model_profiles(
        &self,
        profiles: crate::model_metadata::rules::ModelRulesMap,
    ) -> Result<()> {
        for profile in profiles.values() {
            profile.validate().map_err(policy_error)?;
        }
        *poison::write(&self.model_state.profiles) = profiles;
        Ok(())
    }

    /// Update visibility without replacing the handle used by pending dispatches.
    pub fn set_hidden_models(&self, models: Vec<String>) {
        let hidden = hidden_model_keys(models);
        *poison::write(&self.model_state.hidden_models) = hidden;
        self.candidate_availability.notify_waiters();
    }

    pub fn set_model_reasoning_allowed_levels(
        &self,
        allowed_levels: BTreeMap<String, Vec<String>>,
    ) -> Result<()> {
        let allowed_levels =
            normalize_model_reasoning_allowed_levels(allowed_levels).map_err(policy_error)?;
        *poison::mutex(&self.model_state.reasoning_allowed_levels) = allowed_levels;
        Ok(())
    }

    pub fn set_model_context_policies(
        &self,
        policies: BTreeMap<String, ModelContextPolicy>,
    ) -> Result<()> {
        let policies = normalize_model_context_policies(policies).map_err(policy_error)?;
        *poison::mutex(&self.model_state.context_policies) = policies;
        Ok(())
    }

    /// Explicit client tiers still take precedence over the operator's default.
    pub fn set_model_service_tier_overrides(
        &self,
        overrides: BTreeMap<String, DefaultServiceTier>,
    ) -> Result<()> {
        let overrides = normalize_model_service_tier_overrides(overrides).map_err(policy_error)?;
        *poison::mutex(&self.model_state.service_tier_overrides) = overrides;
        Ok(())
    }

    pub fn set_model_display_order(&self, models: Vec<String>) {
        let order = normalize_model_ids(models);
        *poison::mutex(&self.model_state.display_order) = order;
    }
}

fn hidden_model_keys(models: Vec<String>) -> BTreeSet<String> {
    models
        .into_iter()
        .map(|model| model_id_key(&model))
        .filter(|model| !model.is_empty())
        .collect()
}

fn policy_error(message: &'static str) -> Error {
    Error::Validation(message.into())
}
