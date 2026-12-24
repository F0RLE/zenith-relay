use super::UpdateAccountInput;
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, credential_local_error},
        records::{normalize_models, validate_models, validate_pool_account},
    },
    error::{ErrorCode, LocalPoolError, Result},
    models::LocalAccountRecord,
};
use zenith_relay_core::{
    PoolAccess,
    accounts::{
        MAX_PURCHASE_COST_MICRO_USD,
        management::{AccountRouteSettings, ManagedAccount},
    },
    pricing::AccountSalePricing,
    providers::chatgpt::connector::import::{account_model_state_is_valid, valid_label},
};

/// The settings owned by account edits, separate from membership and observations.
#[derive(Clone, Eq, PartialEq)]
pub(super) struct AccountPolicy {
    pub(super) enabled: bool,
    draining: bool,
    label: String,
    routing: AccountRouteSettings,
    allowed_models: Vec<String>,
    excluded_models: Vec<String>,
    sale_pricing: AccountSalePricing,
}

impl AccountPolicy {
    pub(super) fn read(account: &LocalAccountRecord) -> Self {
        Self {
            enabled: account.account.enabled,
            draining: account.account.draining,
            label: account.account.label.clone(),
            routing: account.route_settings(),
            allowed_models: account.allowed_models.clone(),
            excluded_models: account.excluded_models.clone(),
            sale_pricing: account.sale_pricing.clone(),
        }
    }

    pub(super) fn apply_update(&mut self, input: UpdateAccountInput) -> Result<()> {
        if let Some(label) = input.label {
            validate_label(&label)?;
            self.label = label.trim().to_owned();
        }
        if let Some(priority) = input.priority {
            self.routing.priority = priority;
        }
        if let Some(weight) = input.weight {
            if weight == 0 {
                return Err(LocalPoolError::invalid_state(
                    "account weight must be positive",
                ));
            }
            self.routing.weight = weight;
        }
        if let Some(models) = input.allowed_models {
            self.allowed_models = normalize_models(models)?;
        }
        if let Some(models) = input.excluded_models {
            self.excluded_models = normalize_models(models)?;
        }
        if let Some(draining) = input.draining {
            self.draining = draining;
        }
        if let Some(cost) = input.purchase_cost_micro_usd {
            if cost > MAX_PURCHASE_COST_MICRO_USD {
                return Err(LocalPoolError::invalid_state(
                    "account purchase cost is too large",
                ));
            }
            self.routing.purchase_cost_micro_usd = (cost > 0).then_some(cost);
        }
        if let Some(pricing) = input.sale_pricing {
            if !pricing.is_valid() {
                return Err(LocalPoolError::invalid_state(
                    "invalid account selling prices",
                ));
            }
            self.sale_pricing = pricing;
        }
        Ok(())
    }

    pub(super) fn pool_access(&self, in_pool: bool) -> PoolAccess<'_> {
        PoolAccess {
            enabled: self.enabled,
            in_pool,
            draining: self.draining,
            allowed_models: &self.allowed_models,
            excluded_models: &self.excluded_models,
        }
    }

    pub(super) fn apply_to(&self, account: &mut LocalAccountRecord) {
        account.account.enabled = self.enabled;
        account.account.draining = self.draining;
        account.account.label.clone_from(&self.label);
        account.set_route_settings(self.routing);
        account.allowed_models.clone_from(&self.allowed_models);
        account.excluded_models.clone_from(&self.excluded_models);
        account.sale_pricing.clone_from(&self.sale_pricing);
    }
}

fn validate_label(label: &str) -> Result<()> {
    if !valid_label(label) {
        return Err(LocalPoolError::invalid_state("account label is invalid"));
    }
    Ok(())
}

pub(super) fn validate_account_record(account: &LocalAccountRecord) -> Result<()> {
    validate_label(&account.account.label)?;
    if account.recovery.is_some() && (account.account.enabled || account.account.in_pool) {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "account requires local recovery before use",
        ));
    }
    if !account_model_state_is_valid(account) {
        return Err(LocalPoolError::invalid_state(
            "account must have a configured or discovered model catalog",
        ));
    }
    for models in [
        &account.models,
        &account.allowed_models,
        &account.excluded_models,
    ] {
        validate_models(models)?;
    }
    let credentials = CredentialStore::from_backend(NativeSecretBackend)
        .require(&account.account.id)
        .map_err(credential_local_error)?;
    if account.account.in_pool {
        validate_pool_account(&credentials, account.image_pool_enabled)?;
    }
    if credentials.provider_account_id().is_none() {
        return Err(LocalPoolError::invalid_state(
            "account credentials do not contain a provider account id",
        ));
    }
    if credentials.has_oauth() {
        credentials.to_token_set().map_err(credential_local_error)?;
    }
    Ok(())
}
