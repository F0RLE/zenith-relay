use super::{LocalPoolStore, RecordUpdate};
use crate::local_pool::{
    error::{LocalPoolError, Result},
    models::{AutomationRecords, GatewaySettings, LocalAccountRecord, ProviderSourceRecord},
};
use zenith_relay_core::{
    normalize_image_base_model, normalize_model_context_policies, normalize_model_ids,
    normalize_model_reasoning_allowed_levels, normalize_model_service_tier_overrides,
    usage::normalize_model_price_keys,
};

impl LocalPoolStore {
    pub fn replace_gateway(&mut self, gateway: GatewaySettings) -> Result<()> {
        let gateway = normalize_gateway_settings(gateway)?;
        if gateway == self.gateway {
            return Ok(());
        }
        gateway.validate().map_err(LocalPoolError::invalid_state)?;
        self.commit_record_update(RecordUpdate {
            gateway: Some(gateway),
            ..Default::default()
        })
    }

    pub fn replace_pool_configuration(
        &mut self,
        gateway: GatewaySettings,
        sources: Vec<ProviderSourceRecord>,
        accounts: Vec<LocalAccountRecord>,
    ) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            gateway: Some(normalize_gateway_settings(gateway)?),
            sources: Some(sources),
            accounts: Some(accounts),
            ..Default::default()
        })
    }

    pub fn set_gateway_enabled(&mut self, enabled: bool) -> Result<()> {
        let mut updated_gateway = self.gateway.clone();
        updated_gateway.enabled = enabled;
        self.replace_gateway(updated_gateway)
    }

    pub fn reset_local_records(&mut self) -> Result<()> {
        let trashed_ids = self
            .account_trash
            .iter()
            .map(|entry| entry.record.account.id.clone())
            .collect::<Vec<_>>();
        if !trashed_ids.is_empty() {
            self.purge_trashed_accounts(&trashed_ids)?;
        }
        self.replace_inventory(RecordUpdate {
            gateway: Some(GatewaySettings::default()),
            sources: Some(Vec::new()),
            accounts: Some(Vec::new()),
            keys: Some(Vec::new()),
            automations: Some(AutomationRecords::default()),
            ..Default::default()
        })
    }
}

fn normalize_gateway_settings(mut gateway: GatewaySettings) -> Result<GatewaySettings> {
    gateway.hidden_models = normalize_model_ids(gateway.hidden_models);
    gateway.model_price_overrides = normalize_model_price_keys(gateway.model_price_overrides);
    gateway.model_reasoning_allowed_levels =
        normalize_model_reasoning_allowed_levels(gateway.model_reasoning_allowed_levels)
            .map_err(LocalPoolError::invalid_state)?;
    gateway.model_service_tier_overrides =
        normalize_model_service_tier_overrides(gateway.model_service_tier_overrides)
            .map_err(LocalPoolError::invalid_state)?;
    gateway.model_context_policies =
        normalize_model_context_policies(gateway.model_context_policies)
            .map_err(LocalPoolError::invalid_state)?;
    gateway.model_display_order = normalize_model_ids(gateway.model_display_order);
    gateway.image_base_model = normalize_image_base_model(gateway.image_base_model)
        .map_err(LocalPoolError::invalid_state)?;
    Ok(gateway)
}
