use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zenith_relay_core::{
    AccountPoolCatalog, ApiModelPriceOverride, ModelRules, PoolAccess, PoolParticipant,
    ProviderSource, SourceProtocolBinding, SourceProtocolConfig, SourceProtocolResolution, WireApi,
    accounts::{AccountProxyHint, AccountRecord},
    automations::{WakeAutomationState, WakeModelInventory, WakeTask},
    quota::AccountQuotaLimits,
    usage::{normalize_model_price_keys, validate_model_price_overrides},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSourceRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_access: Option<zenith_relay_core::providers::keys::KeyAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase_cost_micro_usd: Option<u64>,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub in_pool: bool,
    #[serde(default)]
    pub draining: bool,
    pub base_url: String,
    pub secret_ref: String,
    /// Explicit LiteLLM namespace used for source pricing.  Legacy records
    /// leave this unset and therefore only use provider evidence/manual data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_provider: Option<String>,
    /// Opt-in canonical family fallback (for example `openai`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_provider_family: Option<String>,
    pub wire_api: WireApi,
    #[serde(default)]
    pub protocol_bindings: Vec<SourceProtocolBinding>,
    #[serde(default)]
    pub protocol_config: SourceProtocolConfig,
    pub models: Vec<String>,
    /// Stored proxy used for every request to this source. The URL and its
    /// credentials stay in the proxy pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_id: Option<String>,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub excluded_models: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub recovery_delay_seconds: u64,
    #[serde(default)]
    pub model_price_overrides: BTreeMap<String, ApiModelPriceOverride>,
    #[serde(default)]
    pub detected_model_prices: BTreeMap<String, ApiModelPriceOverride>,
    #[serde(default)]
    pub last_used_at: Option<String>,
    pub last_test_at: Option<String>,
    pub last_test_status: Option<String>,
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_issue: Option<zenith_relay_core::SourceCatalogIssue>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalGatewayKeyRecord {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    #[serde(default)]
    pub system: bool,
    pub secret_ref: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAccountRecord {
    pub account: AccountRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_proxy_endpoint: Option<String>,
    /// Non-secret issuing-client identity survives credential loss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_kind: Option<zenith_relay_core::providers::chatgpt::OAuthClientKind>,
    /// Email-independent grant hash used to reserve connections during moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_principal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_network: Option<SignInNetwork>,
    /// Images access requires its own explicit local opt-in.
    #[serde(default)]
    pub image_pool_enabled: bool,
    /// Explicit official pricing family. Older ChatGPT accounts default to
    /// `openai` in the resolver without requiring a migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_family: Option<String>,
    #[serde(default)]
    pub purchase_cost_micro_usd: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "zenith_relay_core::pricing::AccountSalePricing::is_empty"
    )]
    pub sale_pricing: zenith_relay_core::pricing::AccountSalePricing,
    #[serde(default, skip_serializing_if = "AccountQuotaLimits::is_unlimited")]
    pub quota_limits: AccountQuotaLimits,
    /// Local recovery evidence; dispatch requires separate admission.
    #[serde(
        default,
        alias = "remoteLocation",
        skip_serializing_if = "Option::is_none"
    )]
    pub recovery: Option<serde_json::Value>,
    pub wire_api: WireApi,
    pub models: Vec<String>,
    /// The last successful upstream discovery snapshot. `models` remains the
    /// imported/configured baseline and must not be replaced by background
    /// refreshes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_models: Option<Vec<String>>,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub excluded_models: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub cooldowns: BTreeMap<String, u64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    /// Observation from the official Codex client. This is informational and
    /// must never be used as a routing or account-switch hard block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_auth_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_client_login_redirect_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInNetwork {
    pub from_file: bool,
    pub hint: AccountProxyHint,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashedLocalAccount {
    #[serde(default)]
    pub trash_id: String,
    pub record: LocalAccountRecord,
    pub trashed_at_ms: u64,
}

impl LocalAccountRecord {
    pub(crate) fn sign_in_enabled(&self) -> bool {
        // This is an inventory prefilter only. Legacy records have no issuer;
        // the operation must resolve it from the protected grant before use.
        self.oauth_client_kind
            .is_none_or(zenith_relay_core::providers::access::AuthSwitches::desktop_account)
    }

    pub(crate) fn can_monitor_quota(&self) -> bool {
        self.sign_in_enabled()
            && self.recovery.is_none()
            && self.account.is_automatic_quota_monitoring_eligible()
    }

    pub(crate) fn can_set_new_quota_limit(&self, plan_use_enabled: bool) -> bool {
        plan_use_enabled && self.recovery.is_none() && self.account.candidate_health().is_eligible()
    }

    pub fn pool_models(&self, codex_text_models_enabled: bool) -> impl Iterator<Item = &str> {
        AccountPoolCatalog::new(
            self.effective_models(),
            self.oauth_client_kind.unwrap_or_default(),
            self.account.subscription.plan_type.as_deref(),
            codex_text_models_enabled,
        )
        .model_ids()
    }

    pub(in crate::local_pool) fn wake_model_inventory(&self) -> WakeModelInventory<'_> {
        WakeModelInventory::new(self.effective_models(), self.model_rules())
    }

    fn model_rules(&self) -> ModelRules {
        ModelRules::from_allow_deny(&self.allowed_models, &self.excluded_models)
    }

    pub fn has_pool_models(&self, settings: &super::GatewaySettings) -> bool {
        if !self.sign_in_enabled() {
            return false;
        }
        let rules = self.model_rules();
        self.pool_models(settings.codex_text_models_enabled)
            .any(|model| {
                rules.allows(model)
                    && !settings
                        .hidden_models
                        .iter()
                        .any(|hidden| hidden.eq_ignore_ascii_case(model))
            })
    }

    pub(crate) fn preserve_local_pool_settings(&mut self, previous: &Self) {
        self.recovery.clone_from(&previous.recovery);
        self.allowed_models.clone_from(&previous.allowed_models);
        self.excluded_models.clone_from(&previous.excluded_models);
        if self.oauth_client_kind.unwrap_or_default()
            == previous.oauth_client_kind.unwrap_or_default()
            && self.account.identity.identity_hash == previous.account.identity.identity_hash
        {
            self.quota_limits = previous.quota_limits;
            self.sale_pricing.clone_from(&previous.sale_pricing);
            self.hosted_note.clone_from(&previous.hosted_note);
            self.imported_proxy_endpoint
                .clone_from(&previous.imported_proxy_endpoint);
        }
    }

    pub(crate) fn copy_client_login_observation(&mut self, source: &Self) {
        self.client_auth_status
            .clone_from(&source.client_auth_status);
        self.last_client_login_redirect_at_ms = source.last_client_login_redirect_at_ms;
    }

    /// Compares the operational record while ignoring Codex client-login
    /// observations. Those can change during a credential transaction and do
    /// not prove that this record was replaced.
    pub fn matches_rollback_snapshot(&self, attempted: &Self) -> bool {
        let mut comparable = self.clone();
        comparable.copy_client_login_observation(attempted);
        comparable == *attempted
    }

    pub fn normalize(&mut self) {
        self.image_pool_enabled &= self.account.in_pool;
        self.account.label = self.account.label.trim().to_string();
        self.models = normalized_values(std::mem::take(&mut self.models));
        self.discovered_models = self.discovered_models.take().map(normalized_values);
        self.allowed_models = normalized_values(std::mem::take(&mut self.allowed_models));
        self.excluded_models = normalized_values(std::mem::take(&mut self.excluded_models));
        self.weight = self.weight.max(1);
        self.provider_family = self
            .provider_family
            .take()
            .map(|provider_name| provider_name.trim().to_ascii_lowercase())
            .filter(|provider_name| !provider_name.is_empty());
    }
}
zenith_relay_core::impl_effective_models!(LocalAccountRecord);

impl PoolParticipant for LocalAccountRecord {
    fn pool_access(&self) -> PoolAccess<'_> {
        PoolAccess {
            enabled: self.account.enabled,
            in_pool: self.account.in_pool,
            draining: self.account.draining,
            allowed_models: &self.allowed_models,
            excluded_models: &self.excluded_models,
        }
    }
}

impl zenith_relay_core::accounts::management::ManagedAccount for LocalAccountRecord {
    fn account(&self) -> &AccountRecord {
        &self.account
    }
    fn account_mut(&mut self) -> &mut AccountRecord {
        &mut self.account
    }
    fn requires_recovery(&self) -> bool {
        self.recovery.is_some()
    }
    fn route_settings(&self) -> zenith_relay_core::accounts::management::AccountRouteSettings {
        zenith_relay_core::accounts::management::AccountRouteSettings {
            priority: self.priority,
            weight: self.weight,
            purchase_cost_micro_usd: self.purchase_cost_micro_usd,
        }
    }
    fn set_route_settings(
        &mut self,
        settings: zenith_relay_core::accounts::management::AccountRouteSettings,
    ) {
        self.priority = settings.priority;
        self.weight = settings.weight;
        self.purchase_cost_micro_usd = settings.purchase_cost_micro_usd;
    }
    fn images_enabled(&self) -> bool {
        self.image_pool_enabled
    }
    fn set_images_enabled(&mut self, enabled: bool) {
        self.image_pool_enabled = enabled;
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRecords {
    pub tasks: Vec<WakeTask>,
    pub state: WakeAutomationState,
    #[serde(default)]
    pub weekly_reset_fingerprints: BTreeMap<String, String>,
}

impl Default for AutomationRecords {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            state: WakeAutomationState::new(1_024, 256)
                .expect("static wake automation bounds are valid"),
            weekly_reset_fingerprints: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
pub(crate) fn synthetic_responses_source() -> ProviderSourceRecord {
    ProviderSourceRecord {
        in_pool: true,
        secret_ref: "source:test".into(),
        models: vec!["model-a".into()],
        ..ProviderSourceRecord::new(
            "source".into(),
            "Provider".into(),
            "https://provider.test/v1".into(),
            WireApi::Responses,
        )
    }
}

impl ProviderSourceRecord {
    pub(in crate::local_pool) fn new(
        id: String,
        name: String,
        base_url: String,
        wire_api: WireApi,
    ) -> Self {
        Self {
            secret_ref: format!("source:{id}"),
            key_access: None,
            purchase_cost_micro_usd: None,
            id,
            name,
            enabled: true,
            in_pool: false,
            draining: false,
            protocol_config: SourceProtocolConfig::automatic(&base_url),
            base_url,
            pricing_provider: None,
            official_provider_family: None,
            wire_api,
            protocol_bindings: Vec::new(),
            models: Vec::new(),
            proxy_id: None,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            priority: 0,
            weight: default_weight(),
            recovery_delay_seconds: 0,
            model_price_overrides: BTreeMap::new(),
            detected_model_prices: BTreeMap::new(),
            last_used_at: None,
            last_test_at: None,
            last_test_status: None,
            last_error: None,
            catalog_issue: None,
        }
    }

    pub(in crate::local_pool) fn to_provider_source(
        &self,
        api_key: String,
        proxy_url: Option<String>,
    ) -> ProviderSource {
        ProviderSource {
            id: self.id.clone(),
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            api_key,
            wire_api: self.wire_api,
            models: self.models.clone(),
            proxy_url,
        }
    }

    pub fn normalize(&mut self) {
        self.name = self.name.trim().to_string();
        self.base_url = self.base_url.trim().to_string();
        if let Some(access) = self.key_access {
            // Invalid credentials fail validation before any dispatch.
            let _ = access.bind_protocol(&self.base_url, &mut self.protocol_config);
        } else {
            self.protocol_config.credential_protocols = None;
        }
        self.pricing_provider = self
            .pricing_provider
            .take()
            .map(|pricing_provider| pricing_provider.trim().to_ascii_lowercase())
            .filter(|pricing_provider| !pricing_provider.is_empty());
        self.official_provider_family = self
            .official_provider_family
            .take()
            .map(|provider_family| provider_family.trim().to_ascii_lowercase())
            .filter(|provider_family| !provider_family.is_empty());
        self.models = normalized_values(std::mem::take(&mut self.models));
        self.allowed_models = normalized_values(std::mem::take(&mut self.allowed_models));
        self.excluded_models = normalized_values(std::mem::take(&mut self.excluded_models));
        self.model_price_overrides =
            normalize_model_price_keys(std::mem::take(&mut self.model_price_overrides));
        self.detected_model_prices =
            normalize_model_price_keys(std::mem::take(&mut self.detected_model_prices));
        self.weight = self.weight.max(1);
    }

    pub fn validate_price_overrides(&self) -> Result<(), &'static str> {
        if self.purchase_cost_micro_usd.is_some_and(|cost| {
            !self.personal_subscription()
                || cost > zenith_relay_core::accounts::MAX_PURCHASE_COST_MICRO_USD
        }) {
            return Err("invalid subscription purchase cost");
        }
        validate_model_price_overrides(&self.model_price_overrides)?;
        validate_model_price_overrides(&self.detected_model_prices)
    }

    /// Resolves the legacy single-protocol fields into the same shape used by
    /// current multi-protocol records without mutating persisted legacy data.
    pub fn effective_protocol_bindings(&self) -> Result<Vec<SourceProtocolBinding>, String> {
        SourceProtocolResolution::resolved_protocol_bindings(self)
    }

    pub fn validate_protocol_bindings(&self) -> Result<(), String> {
        let bindings = self.effective_protocol_bindings()?;
        if let Some(access) = self.key_access {
            access
                .validate_routes(&self.base_url, &bindings)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn personal_subscription(&self) -> bool {
        self.key_access.is_some_and(|a| a.connector.subscription())
    }

    pub fn expiring_grant(&self) -> bool {
        self.key_access
            .is_some_and(|a| a.grant_expires_at_ms.is_some())
    }

    #[cfg(test)]
    pub fn models_for_wire_api(&self, wire_api: WireApi) -> Result<Vec<String>, String> {
        SourceProtocolResolution::resolved_models(self, Some(wire_api))
    }
}

zenith_relay_core::impl_stored_source_record!(ProviderSourceRecord);

fn default_weight() -> u32 {
    1
}
