use super::sync::core_error;
use super::{
    current_time_ms, is_configured_pool_account, local_pool_source_ids, runtime_account_enabled,
    runtime_account_operational_state,
};
use crate::launcher::settings::Application;
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        authority::{credential_persistence, default_refresh_adapter},
        credentials::{
            CredentialStore, StoredCodexCredentials,
            credential_invalid_state_error as account_credential_error,
        },
        proxy::{ProxyPool, ProxyRefreshClient, resolve_effective_proxy},
        records::CODEX_RESPONSES_URL,
    },
    error::{ErrorCode, LocalPoolError, Result},
    models::{GatewaySettings, LocalAccountRecord, ProviderSourceRecord},
    profiles::codex,
    state::{CachedAccountCredential, DesktopState, LocalRuntimeInputs},
    store::gateway_keys::LoadedGatewayKey,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};
use zenith_relay_core::error_codes;
use zenith_relay_core::{
    GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey, PoolParticipant, ProxyConfig,
    QUOTA_STALE_AFTER_MS, RuntimeChatGptAccount, RuntimeChatGptAuth, RuntimeMixedLocalKey,
    RuntimeSource, SourceTransportRecord,
    accounts::TokenAuthority,
    providers::chatgpt::{AgentIdentityCredential, connector::credentials::validate_pool_account},
};

/// A malformed source record must not make an otherwise usable local pool
/// disappear. Keep the source in the inventory, exclude only its runtime
/// route, and expose stable codes to the UI so it can be repaired.
const SOURCE_PROTOCOL_INVALID_CODE: &str = error_codes::SOURCE_PROTOCOL_INVALID;
const SOURCE_RUNTIME_INVALID_CODE: &str = error_codes::SOURCE_RUNTIME_INVALID;

pub(in crate::local_pool) async fn runtime_from_store(
    state: &DesktopState,
) -> Result<Arc<GatewayRuntime>> {
    crate::diagnostics::breadcrumb("gateway-runtime", "build_started", &[]);
    let codex_home = crate::platform::default_codex_home();
    let protected_account_id =
        managed_chatgpt_account_id_for_reserve(&codex_home, &state.profile_backup_root());
    let LocalRuntimeInputs {
        gateway: settings,
        gateway_keys,
        sources: source_records,
        accounts: account_records,
        wake_tasks,
        source_api_keys,
        account_credentials,
    } = state.runtime_inputs()?;
    let pool_routing = settings.pool_routing_for(&source_records, &account_records);
    let credential_facts = account_credentials
        .iter()
        .map(|(id, credential)| (id.clone(), credential.as_ref().map(|row| row.facts)))
        .collect();
    let account_resources = super::account_resources::project_account_scheduling_resources(
        &settings,
        &account_records,
        &wake_tasks,
        Some(&credential_facts),
        current_time_ms(),
    );
    let quota_stale_after_ms = QUOTA_STALE_AFTER_MS;
    // The managed profile can expose every verified source protocol. Requests
    // still select only the protocol they actually use at the gateway edge.
    let mut pool_source_ids = local_pool_source_ids(&source_records);
    let proxy_pool = ProxyPool::load().unwrap_or_default();
    let (sources, source_ids) =
        admit_runtime_sources(state, source_records, &source_api_keys, &proxy_pool);
    // Key scopes must reference only source executors admitted above. Keeping
    // a stale id for a malformed or credential-less source can make the core
    // reject an otherwise valid mixed pool while rebuilding the gateway.
    pool_source_ids.retain(|source_id| source_ids.contains(source_id));
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let authority = state.token_authority();
    let AdmittedAccounts {
        accounts,
        pool_account_ids,
        refresh_proxies,
        agent_identities,
    } = admit_runtime_accounts(
        authority.as_ref(),
        &settings,
        account_records,
        &account_credentials,
        &proxy_pool,
    )?;
    let pool_source_ids = pool_source_ids.into_iter().collect::<Vec<_>>();
    let pool_account_ids = pool_account_ids.into_iter().collect::<Vec<_>>();
    let wire_apis = zenith_relay_core::protocol::local_gateway_client_wire_apis();
    let keys = gateway_keys
        .into_iter()
        .map(|LoadedGatewayKey { record, secret }| RuntimeMixedLocalKey {
            key: LocalGatewayKey {
                id: record.id,
                secret,
            },
            enabled: record.enabled,
            source_ids: Some(pool_source_ids.clone()),
            account_ids: Some(pool_account_ids.clone()),
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
            wire_apis: Some(wire_apis.clone()),
        })
        .collect();
    let oauth = Arc::new(ProxyRefreshClient::new(refresh_proxies)?);
    let refresh = Arc::new(
        default_refresh_adapter(
            state.transient_root(),
            credentials.clone(),
            oauth,
            zenith_relay_core::accounts::TOKEN_REFRESH_SKEW_MS,
        )
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                format!("failed to initialize account refresh locks: {error:?}"),
            )
        })?,
    );
    let persistence = Arc::new(credential_persistence(
        credentials,
        state.account_metadata_sink(),
        state.transient_root(),
    ));
    let auth = RuntimeChatGptAuth {
        token_authority: authority,
        refresh_adapter: refresh,
        persistence_adapter: persistence,
        refresh_skew_ms: zenith_relay_core::accounts::TOKEN_REFRESH_SKEW_MS,
        agent_identities,
    };
    let options = GatewayRuntimeOptions {
        diagnostics_enabled: crate::diagnostics::is_debug_enabled,
        rotation_debug: Some(Arc::new(crate::diagnostics::rotation::RotationLogger)),
        tool_policy: settings.tool_policy,
        max_retry_candidates: usize::from(settings.max_retry_candidates),
        pool_routing: Some(pool_routing),
        hidden_models: settings.hidden_models,
        default_service_tier: settings.default_service_tier,
        quota_stale_after_ms,
        native_codex_images_only: !settings.codex_text_models_enabled,
        model_metadata_catalog: Some(state.model_metadata_loader().catalog_handle()),
        model_reasoning_allowed_levels: settings.model_reasoning_allowed_levels,
        model_context_policies: settings.model_context_policies,
        model_service_tier_overrides: settings.model_service_tier_overrides,
        model_display_order: settings.model_display_order,
        response_affinity_store: Some(state.response_affinity_store()),
        continuation_state: Some(state.continuation_state.clone()),
    };
    let usage_callback = state.usage_callback();
    // A desktop configuration can legitimately have no route while the user
    // is editing sources, recovering an account, or has removed its final
    // member. Runtime construction must preserve that manageable state across
    // restarts; individual requests still require an eligible candidate.
    let runtime = GatewayRuntime::from_mixed_pool_allow_unroutable(
        sources,
        accounts,
        keys,
        auth,
        options,
        usage_callback,
    )
    .map_err(|error| {
        let local = core_error(error);
        crate::diagnostics::record_error(
            "gateway-runtime",
            Some("runtime_build_failed"),
            &local.message,
            &[],
        );
        local
    })?;
    runtime.set_activity_callback(state.runtime_activity_callback());
    runtime.set_codex_catalog_hint_callback(state.runtime_model_catalog_callback());
    runtime.set_account_scheduling_resources(account_resources);
    runtime.set_chatgpt_team_breaker_callback(state.runtime_team_breaker_callback());
    runtime.set_codex_background_tasks_enabled(settings.codex_background_tasks_enabled);
    runtime.set_codex_memory_extraction_enabled(settings.codex_memory_extraction_enabled);
    runtime.set_codex_memory_consolidation_enabled(settings.codex_memory_consolidation_enabled);
    runtime.set_codex_websockets_enabled(settings.codex_websockets_enabled);
    for application in Application::ALL {
        runtime.set_key_upstream_protocol(
            application.pool_key_id(),
            settings
                .application_protocols
                .get(&application)
                .copied()
                .unwrap_or_default(),
        );
    }
    runtime.set_route_recovery_enabled(settings.chatgpt_retry_until_available);
    runtime.set_block_degraded_routes_enabled(settings.block_degraded_routes_enabled);
    runtime.set_official_codex_ultra_models(
        crate::local_pool::profiles::codex::official_codex_ultra_models()
            .into_iter()
            .collect(),
    );
    runtime.set_protected_candidate(
        protected_account_id.as_deref(),
        settings.chatgpt_interface_quota_reserve_basis_points,
    );
    crate::diagnostics::breadcrumb("gateway-runtime", "build_completed", &[]);
    Ok(Arc::new(runtime))
}

fn admit_runtime_sources(
    state: &DesktopState,
    source_records: Vec<ProviderSourceRecord>,
    source_api_keys: &BTreeMap<String, Option<String>>,
    proxy_pool: &ProxyPool,
) -> (Vec<RuntimeSource>, HashSet<String>) {
    let mut sources = Vec::new();
    let mut source_ids = HashSet::new();
    for source in source_records {
        let Some(api_key) = source_api_keys.get(&source.id).cloned().flatten() else {
            continue;
        };
        let protocol_bindings = match source.effective_protocol_bindings() {
            Ok(bindings) => bindings,
            Err(_) => {
                quarantine_source_runtime_error(state, &source, SOURCE_PROTOCOL_INVALID_CODE);
                continue;
            }
        };
        let proxy_url = match proxy_pool.source_url(source.proxy_id.as_deref()) {
            Ok(proxy_url) => proxy_url,
            Err(_) => {
                quarantine_source_runtime_error(state, &source, SOURCE_RUNTIME_INVALID_CODE);
                continue;
            }
        };
        let runtime_source = source.to_provider_source(api_key, proxy_url);
        if runtime_source.validate().is_err()
            || source.weight == 0
            || source.recovery_delay_seconds > zenith_relay_core::MAX_SOURCE_RECOVERY_DELAY_SECONDS
        {
            quarantine_source_runtime_error(state, &source, SOURCE_RUNTIME_INVALID_CODE);
            continue;
        }
        if !source_ids.insert(source.id.clone()) {
            quarantine_source_runtime_error(state, &source, SOURCE_RUNTIME_INVALID_CODE);
            continue;
        }
        clear_source_runtime_error(state, &source);
        sources.push(RuntimeSource {
            source: runtime_source,
            protocol_bindings,
            protocol_config: source.protocol_config,
            enabled: source.enabled,
            draining: source.draining,
            priority: source.priority,
            weight: source.weight,
            recovery_delay_seconds: source.recovery_delay_seconds,
            allowed_models: source.allowed_models,
            excluded_models: source.excluded_models,
            last_used_at_ms: source.last_used_at.as_deref().and_then(timestamp_ms),
        });
    }
    (sources, source_ids)
}

struct AdmittedAccounts {
    accounts: Vec<RuntimeChatGptAccount>,
    pool_account_ids: BTreeSet<String>,
    refresh_proxies: Vec<(String, Option<ProxyConfig>)>,
    agent_identities: HashMap<String, AgentIdentityCredential>,
}

struct AdmittedRuntimeAccount {
    account: RuntimeChatGptAccount,
    refresh_proxy: Option<(String, Option<ProxyConfig>)>,
    agent_identity: Option<(String, AgentIdentityCredential)>,
}

fn admit_runtime_accounts(
    authority: &TokenAuthority,
    settings: &GatewaySettings,
    account_records: Vec<LocalAccountRecord>,
    account_credentials: &HashMap<String, Option<Arc<CachedAccountCredential>>>,
    proxy_pool: &ProxyPool,
) -> Result<AdmittedAccounts> {
    let mut accounts = Vec::new();
    let mut pool_account_ids = BTreeSet::new();
    let mut refresh_proxies = Vec::new();
    let mut agent_identities = HashMap::new();
    for account in account_records {
        let in_pool = is_configured_pool_account(&account);
        let selected = settings.account_route_is_selected(&account.account.id);
        if !in_pool && !selected {
            continue;
        }
        let Some(credential) = account_credentials
            .get(&account.account.id)
            .and_then(Option::as_deref)
        else {
            continue;
        };
        let permits_pool =
            validate_pool_account(&credential.stored, account.image_pool_enabled).is_ok();
        // The key scope is independent of executor selection and live health.
        if in_pool && permits_pool {
            pool_account_ids.insert(account.account.id.clone());
        }
        if !selected {
            continue;
        }
        let Some(admitted) = build_runtime_account(
            authority,
            settings,
            account,
            &credential.stored,
            permits_pool,
            proxy_pool,
        )?
        else {
            continue;
        };
        if let Some((account_id, agent)) = admitted.agent_identity {
            agent_identities.insert(account_id, agent);
        }
        accounts.push(admitted.account);
        if let Some(refresh_proxy) = admitted.refresh_proxy {
            refresh_proxies.push(refresh_proxy);
        }
    }
    Ok(AdmittedAccounts {
        accounts,
        pool_account_ids,
        refresh_proxies,
        agent_identities,
    })
}

fn build_runtime_account(
    authority: &TokenAuthority,
    settings: &GatewaySettings,
    account: LocalAccountRecord,
    secret: &StoredCodexCredentials,
    permits_pool: bool,
    proxy_pool: &ProxyPool,
) -> Result<Option<AdmittedRuntimeAccount>> {
    let Some(chatgpt_account_id) = secret.provider_account_id() else {
        return Ok(None);
    };
    let Ok(resolved_proxy) = resolve_effective_proxy(settings, secret) else {
        return Ok(None);
    };
    let account_id = account.account.id.clone();
    let (proxy, proxy_timezone) = resolved_proxy.map_or((None, None), |proxy| {
        let timezone = proxy.timezone(proxy_pool);
        (Some(proxy.config), timezone)
    });
    let agent_identity = secret
        .agent_identity()
        .map(|agent| (account_id.clone(), agent.clone()));
    if secret.has_oauth() {
        authority
            // Bootstrap missing registrations only. Credential mutations and
            // renewal own updates to existing slots; rebuilding unrelated
            // routes must neither wait on their OAuth I/O nor replace their
            // in-flight refresh/pending persistence with a disk snapshot.
            .register_if_absent(
                &account_id,
                secret.to_token_set().map_err(account_credential_error)?,
                account.account.auth_state,
            )
            .map_err(LocalPoolError::invalid_state)?;
    }
    let operational = runtime_account_operational_state(&account.account, current_time_ms());
    let candidate_enabled = permits_pool && runtime_account_enabled(&account, operational);
    let refresh_proxy = secret
        .has_oauth()
        .then(|| (account_id.clone(), proxy.clone()));
    let models = account.effective_models().to_vec();
    Ok(Some(AdmittedRuntimeAccount {
        account: RuntimeChatGptAccount {
            oauth_client_kind: secret.oauth_client_kind(),
            id: account_id,
            source_id: account.account.source_id,
            chatgpt_account_id: chatgpt_account_id.to_string(),
            chatgpt_user_id: secret.provider_user_id().map(str::to_string),
            responses_url: CODEX_RESPONSES_URL.to_string(),
            basis_points_headers: secret.basis_points_headers().cloned(),
            models,
            enabled: candidate_enabled,
            draining: account.account.draining,
            priority: account.priority,
            weight: account.weight,
            allowed_models: account.allowed_models,
            excluded_models: account.excluded_models,
            health: operational.health,
            quota: operational.quota,
            quota_updated_at_ms: account.account.quota.updated_at_ms,
            quota_snapshot: account.account.quota.clone(),
            subscription_plan_type: account.account.subscription.plan_type.clone(),
            subscription_expires_at_ms: account.account.subscription.active_until_ms,
            last_used_at_ms: account.account.last_used_at_ms,
            cooldowns: Default::default(),
            consecutive_failures: 0,
            proxy,
            proxy_timezone,
        },
        refresh_proxy,
        agent_identity,
    }))
}

/// Persist a stable, redacted error for a source that cannot be admitted to
/// the runtime. The source remains visible in the Connections and Pool
/// screens, where the missing runtime candidate is rendered as unavailable;
/// only this source is removed from the current runtime build.
fn quarantine_source_runtime_error(
    state: &DesktopState,
    source: &ProviderSourceRecord,
    code: &str,
) {
    let source_hash = crate::diagnostics::hash_identifier(&source.id);
    crate::diagnostics::record_error(
        "gateway-runtime",
        Some(code),
        "source configuration is invalid and was excluded from the local gateway",
        &[("source", source_hash.clone())],
    );

    if persist_source_runtime_error(state, source, Some(code)).is_err() {
        crate::diagnostics::record_error(
            "gateway-runtime",
            Some("source_runtime_error_persist_failed"),
            "source runtime error could not be saved",
            &[("source", source_hash)],
        );
    }
}

/// Clear only the error owned by runtime admission. Probe/discovery errors
/// belong to their own operation and must not be erased by an unrelated
/// runtime rebuild.
fn clear_source_runtime_error(state: &DesktopState, source: &ProviderSourceRecord) {
    if persist_source_runtime_error(state, source, None).is_err() {
        crate::diagnostics::record_error(
            "gateway-runtime",
            Some("source_runtime_error_clear_failed"),
            "source runtime error could not be cleared",
            &[("source", crate::diagnostics::hash_identifier(&source.id))],
        );
    }
}

fn persist_source_runtime_error(
    state: &DesktopState,
    source: &ProviderSourceRecord,
    code: Option<&str>,
) -> Result<()> {
    let mut store = state.store()?;
    let Some(stored_source) = store.source(&source.id) else {
        return Ok(());
    };
    let current_error = stored_source.last_error.as_deref();
    let is_runtime_error = matches!(
        current_error,
        Some(SOURCE_PROTOCOL_INVALID_CODE | SOURCE_RUNTIME_INVALID_CODE)
    );
    if current_error == code
        || (code.is_none() && !is_runtime_error)
        || !same_source_runtime_configuration(stored_source, source)
    {
        return Ok(());
    }
    let mut updated_source = stored_source.clone();
    updated_source.last_error = code.map(str::to_owned);
    store.upsert_source(updated_source)
}

fn same_source_runtime_configuration(
    stored_source: &ProviderSourceRecord,
    expected_source: &ProviderSourceRecord,
) -> bool {
    // Transport identity includes the catalog. A catalog-only edit must not
    // receive an admission error captured for the previous evidence.
    stored_source.transport_identity() == expected_source.transport_identity()
        && stored_source.name == expected_source.name
        && stored_source.pool_access() == expected_source.pool_access()
        && stored_source.priority == expected_source.priority
        && stored_source.weight == expected_source.weight
        && stored_source.recovery_delay_seconds == expected_source.recovery_delay_seconds
}

/// ChatGPT profile recovery is an optional desktop integration. Its metadata
/// must never prevent the independent local API gateway from starting or from
/// enabling an API source. If the profile needs recovery, omit only the
/// interface quota reserve; profile actions still surface their own errors.
pub(super) fn managed_chatgpt_account_id_for_reserve(
    codex_home: &std::path::Path,
    backup_root: &std::path::Path,
) -> Option<String> {
    (codex::credential_kind(codex_home, backup_root).ok()
        == Some(Some(codex::ProfileCredentialKind::LocalGateway)))
    .then(|| {
        codex::active_managed_account_id(codex_home, backup_root)
            .ok()
            .flatten()
    })
    .flatten()
}

pub(super) fn timestamp_ms(timestamp_text: &str) -> Option<u64> {
    zenith_relay_core::unix_time_ms_from_rfc3339(timestamp_text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::models::synthetic_responses_source;

    #[test]
    fn runtime_errors_only_update_the_matching_source_configuration() {
        let root = crate::files::test_temp_root("runtime-source-error");
        let state = DesktopState::open(root.clone()).unwrap();
        let mut source = synthetic_responses_source();
        source.last_error = Some("catalog_probe_failed".into());
        state
            .store()
            .unwrap()
            .upsert_source(source.clone())
            .unwrap();
        let last_error = || {
            state
                .store()
                .unwrap()
                .source(&source.id)
                .unwrap()
                .last_error
                .clone()
        };

        persist_source_runtime_error(&state, &source, None).unwrap();
        assert_eq!(last_error().as_deref(), Some("catalog_probe_failed"));

        let mut outdated = source.clone();
        outdated.protocol_config.revision += 1;
        persist_source_runtime_error(&state, &outdated, Some(SOURCE_PROTOCOL_INVALID_CODE))
            .unwrap();
        assert_eq!(last_error().as_deref(), Some("catalog_probe_failed"));

        persist_source_runtime_error(&state, &source, Some(SOURCE_PROTOCOL_INVALID_CODE)).unwrap();
        assert_eq!(last_error().as_deref(), Some(SOURCE_PROTOCOL_INVALID_CODE));
        persist_source_runtime_error(&state, &outdated, None).unwrap();
        assert_eq!(last_error().as_deref(), Some(SOURCE_PROTOCOL_INVALID_CODE));
        persist_source_runtime_error(&state, &source, None).unwrap();
        assert_eq!(last_error(), None);

        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}
