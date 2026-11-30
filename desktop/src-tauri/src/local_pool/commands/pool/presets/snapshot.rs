use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, StoredCodexCredentials},
        proxy::{ProxyPool, common_proxy_url},
        records::validate_pool_account,
    },
    error::{ErrorCode, LocalPoolError, Result},
    models::{LocalAccountRecord, ProviderSourceRecord},
    state::DesktopState,
};
use zenith_relay_core::protocol::{
    AccountPresetRule, CONFIGURATION_PRESET_FORMAT, CONFIGURATION_PRESET_SCHEMA_VERSION,
    ConfigurationPreset, ConfigurationPresetSettings, PresetQuotaPolicy, PresetRoutingPolicy,
    SourcePresetRule,
};

pub(super) struct LocalPresetSnapshot {
    pub(super) preset: ConfigurationPreset,
    // These entries follow the inventory order in the projected preset.
    pub(super) sources: Vec<PresetSource>,
    pub(super) account_admission: Vec<Result<()>>,
    pub(super) gateway_base_url: String,
}

pub(super) struct PresetSource {
    pub(super) record: ProviderSourceRecord,
    pub(super) proxy_url: Option<String>,
}

impl LocalPresetSnapshot {
    pub(super) fn read(state: &DesktopState) -> Result<Self> {
        let (gateway, sources, accounts) = {
            let store = state.store()?;
            (
                store.gateway().clone(),
                store.sources().to_vec(),
                store.accounts().to_vec(),
            )
        };
        let proxies = if sources.iter().any(|source| source.proxy_id.is_some()) {
            ProxyPool::load()?
        } else {
            ProxyPool::default()
        };
        let mut source_rules = Vec::with_capacity(sources.len());
        let mut source_bindings = Vec::with_capacity(sources.len());
        for record in sources {
            let proxy_url = proxies.source_url(record.proxy_id.as_deref())?;
            source_rules.push(source_rule(&record, proxy_reference(proxy_url.as_deref())?));
            source_bindings.push(PresetSource { record, proxy_url });
        }
        let credentials = CredentialStore::from_backend(NativeSecretBackend);
        let mut account_rules = Vec::with_capacity(accounts.len());
        let mut account_admission = Vec::with_capacity(accounts.len());
        for record in accounts {
            let credential = credentials.load(&record.account.id).map_err(|error| {
                LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error.to_string())
            })?;
            let (rule, admission) = account_rule(record, credential.as_ref())?;
            account_rules.push(rule);
            account_admission.push(admission);
        }
        let gateway_base_url = gateway.client_base_url();
        let common_proxy_id = proxy_reference(common_proxy_url(&gateway)?.as_deref())?;
        let mut settings = ConfigurationPresetSettings {
            sources: source_rules,
            accounts: account_rules,
            routing: PresetRoutingPolicy {
                tool_policy: Some(gateway.tool_policy),
                max_retry_candidates: gateway.max_retry_candidates,
                pool_routing: gateway.pool_routing,
                default_service_tier: gateway.default_service_tier,
                image_base_model: gateway.image_base_model,
            },
            quota: PresetQuotaPolicy {
                request_timeout_seconds: gateway.quota_request_timeout_seconds,
                account_proxy_required: gateway.account_proxy_required,
                common_proxy_id,
            },
            hidden_models: gateway.hidden_models,
            model_price_overrides: gateway.model_price_overrides,
            model_reasoning_allowed_levels: gateway.model_reasoning_allowed_levels,
            model_reasoning_allowed_levels_present: true,
            model_context_policies: gateway.model_context_policies,
            model_context_policies_present: true,
            model_service_tier_overrides: gateway.model_service_tier_overrides,
            model_display_order: gateway.model_display_order,
            model_service_tier_overrides_present: true,
            model_display_order_present: true,
        };
        settings.routing.pool_routing = Some(settings.resolved_pool_routing());
        Ok(Self {
            preset: ConfigurationPreset {
                format: CONFIGURATION_PRESET_FORMAT.to_string(),
                schema_version: CONFIGURATION_PRESET_SCHEMA_VERSION,
                settings,
            },
            sources: source_bindings,
            account_admission,
            gateway_base_url,
        })
    }
}

fn source_rule(source: &ProviderSourceRecord, proxy_id: Option<String>) -> SourcePresetRule {
    SourcePresetRule {
        legacy_protocol_mode: None,
        id: source.id.clone(),
        name: source.name.clone(),
        base_url: source.base_url.trim_end_matches('/').to_owned(),
        pricing_provider: source.pricing_provider.clone(),
        official_provider_family: source.official_provider_family.clone(),
        proxy_id,
        wire_api: source.wire_api,
        protocol_bindings: source.protocol_bindings.clone(),
        enabled: source.enabled,
        in_pool: source.in_pool,
        allowed_models: source.allowed_models.clone(),
        excluded_models: source.excluded_models.clone(),
        priority: source.priority,
        weight: source.weight,
        recovery_delay_seconds: source.recovery_delay_seconds,
        model_price_overrides: source.model_price_overrides.clone(),
    }
}

pub(super) fn account_rule(
    record: LocalAccountRecord,
    credential: Option<&StoredCodexCredentials>,
) -> Result<(AccountPresetRule, Result<()>)> {
    let admission = credential
        .ok_or_else(|| {
            LocalPoolError::new(ErrorCode::NotFound, "pool account credentials are missing")
        })
        .and_then(|credential| validate_pool_account(credential, record.image_pool_enabled));
    Ok((
        AccountPresetRule {
            id: record.account.id,
            identity_hint: record
                .account
                .identity
                .identity_hash
                .chars()
                .take(12)
                .collect(),
            enabled: record.account.enabled,
            in_pool: record.account.in_pool,
            allowed_models: record.allowed_models,
            excluded_models: record.excluded_models,
            priority: record.priority,
            weight: record.weight,
            proxy_id: proxy_reference(credential.and_then(StoredCodexCredentials::proxy_url))?,
            bypass_common_proxy: credential
                .is_some_and(StoredCodexCredentials::bypass_common_proxy),
        },
        admission,
    ))
}

fn proxy_reference(url: Option<&str>) -> Result<Option<String>> {
    url.map(zenith_relay_core::proxy_reference_id)
        .transpose()
        .map_err(LocalPoolError::invalid_state)
}
