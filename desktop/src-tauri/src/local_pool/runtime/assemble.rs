use super::sync::core_error;
use super::{
    current_time_ms, managed_pool_scope, managed_pool_source_id, project_runtime_account_policy,
    runtime_account_operational_state,
};
use crate::launcher::settings::Application;
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        authority::{account_refresh_adapter, credential_persistence},
        credentials::{
            CredentialStore, credential_invalid_state_error as account_credential_error,
        },
        proxy::{ProxyPool, ProxyRefreshClient, resolve_effective_proxy},
        records::CODEX_RESPONSES_URL,
    },
    error::{ErrorCode, LocalPoolError, Result},
    models::{GatewaySettings, LocalAccountRecord, ProviderSourceRecord},
    source_connection::RuntimeKey,
    state::{CachedAccountCredential, DesktopState, LocalRuntimeInputs},
    store::gateway_keys::LoadedGatewayKey,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};
use zenith_relay_core::error_codes;
use zenith_relay_core::{
    GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey, PoolParticipant, PreparedRuntimeSource,
    ProxyConfig, QUOTA_STALE_AFTER_MS, RuntimeChatGptAccount, RuntimeChatGptAuth,
    RuntimeMixedLocalKey, RuntimeSourcePolicyRecord, RuntimeSourcePrepareError,
    SourceTransportRecord, accounts::TokenAuthority, providers::chatgpt::AgentIdentityCredential,
    providers::connectors::AccountAction,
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
    let mut account_resources = super::account_resources::project_account_scheduling_resources(
        &settings,
        &account_records,
        &wake_tasks,
        Some(&credential_facts),
        current_time_ms(),
    );
    let quota_stale_after_ms = QUOTA_STALE_AFTER_MS;
    // The managed profile can expose every verified source protocol. Requests
    // still select only the protocol they actually use at the gateway edge.
    let model_metadata_catalog = state.model_metadata_loader().catalog_handle();
    let proxy_pool = ProxyPool::load().unwrap_or_default();
    let (sources, pool_source_ids) = admit_runtime_sources(
        state,
        &source_records,
        &source_api_keys,
        &proxy_pool,
        &model_metadata_catalog.snapshot(),
    );
    let scope = managed_pool_scope(pool_source_ids, &account_records);
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let authority = state.token_authority();
    let AdmittedAccounts {
        accounts,
        refresh_proxies,
        agent_identities,
    } = admit_runtime_accounts(
        authority.as_ref(),
        &settings,
        &account_records,
        &account_credentials,
        &proxy_pool,
    )?;
    let executors = accounts
        .iter()
        .map(|row| row.id.as_str())
        .collect::<HashSet<_>>();
    super::account_resources::project_account_supply(
        &mut account_resources,
        &settings,
        &account_records,
        |id| executors.contains(id),
    );
    let pool_source_ids = scope
        .source_ids
        .map(|ids| ids.into_iter().collect::<Vec<_>>());
    let pool_account_ids = scope
        .account_ids
        .map(|ids| ids.into_iter().collect::<Vec<_>>());
    let wire_apis = zenith_relay_core::protocol::local_gateway_client_wire_apis();
    let keys = gateway_keys
        .into_iter()
        .map(|LoadedGatewayKey { record, secret }| RuntimeMixedLocalKey {
            key: LocalGatewayKey {
                id: record.id,
                secret,
            },
            enabled: record.enabled,
            source_ids: pool_source_ids.clone(),
            account_ids: pool_account_ids.clone(),
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
            wire_apis: Some(wire_apis.clone()),
        })
        .collect();
    let oauth = Arc::new(ProxyRefreshClient::new(refresh_proxies)?);
    let refresh = Arc::new(
        account_refresh_adapter(
            state,
            credentials.clone(),
            oauth,
            zenith_relay_core::accounts::TOKEN_REFRESH_SKEW_MS,
            None,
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
        request_policy: settings.request_policy,
        route_recovery_enabled: settings.chatgpt_retry_until_available,
        preserve_oauth_request_ownership: true,
        rotate_mixed_supply: true,
        max_retry_candidates: usize::from(settings.max_retry_candidates),
        pool_routing: Some(pool_routing),
        hidden_models: settings.hidden_models,
        default_service_tier: settings.default_service_tier,
        quota_stale_after_ms,
        native_codex_images_only: !settings.codex_text_models_enabled,
        model_metadata_catalog: Some(model_metadata_catalog),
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
    runtime
        .set_model_profiles(settings.model_profiles)
        .map_err(core_error)?;
    runtime.set_activity_callback(state.runtime_activity_callback());
    let owner = Arc::downgrade(&state.owner);
    runtime.set_muse_rejection_callback(move |source, child, revision| {
        let owner = owner.upgrade();
        let source = source.to_owned();
        async move {
            let Some(owner) = owner else { return };
            let state = DesktopState { owner };
            // A client disconnect while waiting for an in-progress setup
            // transaction must not cancel the vault checkpoint.
            let checkpoint = tokio::spawn(async move {
                crate::local_pool::refresh::sources::reject_muse(&state, &source, child, revision)
                    .await
            });
            if !matches!(checkpoint.await, Ok(Ok(()))) {
                crate::diagnostics::record_error(
                    "refresh",
                    Some("muse_rejection_checkpoint_failed"),
                    "could not persist the rejected provider key",
                    &[],
                );
            }
        }
    });
    let refresh = state.refresh.clone();
    runtime.set_siwc_quota_callback(move |_, member| refresh.check_linked_quota(member));
    runtime.set_codex_catalog_hint_callback(state.runtime_model_catalog_callback());
    super::account_resources::project_subscription_supply(
        &mut account_resources,
        &source_records,
        |id| runtime.has_configured_source_route(id),
    );
    runtime.set_account_scheduling_resources(account_resources);
    runtime.set_chatgpt_team_breaker_callback(state.runtime_team_breaker_callback());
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
    runtime.set_official_codex_modes(crate::local_pool::profiles::codex::bundled_codex_modes());
    crate::diagnostics::breadcrumb("gateway-runtime", "build_completed", &[]);
    Ok(Arc::new(runtime))
}

fn admit_runtime_sources(
    state: &DesktopState,
    source_records: &[ProviderSourceRecord],
    source_api_keys: &BTreeMap<String, Option<RuntimeKey>>,
    proxy_pool: &ProxyPool,
    catalog: &zenith_relay_core::model_metadata::ModelMetadataCatalog,
) -> (Vec<PreparedRuntimeSource>, BTreeSet<String>) {
    let mut sources = Vec::new();
    let mut source_ids = HashSet::new();
    let mut pool_ids = BTreeSet::new();
    for source in source_records {
        if !crate::local_pool::source_connection::grant_enabled(source) {
            continue;
        }
        if source.in_pool && source.personal_subscription() {
            pool_ids.insert(source.id.clone());
        }
        let Some(key) = source_api_keys.get(&source.id).and_then(Option::as_ref) else {
            continue;
        };
        if source.key_access.is_some()
            && crate::local_pool::source_connection::validate_key_access(source, &key.api_key)
                .is_err()
        {
            quarantine_source_runtime_error(state, source, SOURCE_RUNTIME_INVALID_CODE);
            continue;
        }
        let proxy_url = match proxy_pool.source_url(source.proxy_id.as_deref()) {
            Ok(proxy_url) => proxy_url,
            Err(_) => {
                quarantine_source_runtime_error(state, source, SOURCE_RUNTIME_INVALID_CODE);
                continue;
            }
        };
        let update = source.runtime_source_policy_update();
        let prepared = match PreparedRuntimeSource::new(
            source.to_provider_source(key.api_key.clone(), proxy_url),
            &source.protocol_config,
            &source.protocol_bindings,
            update.policy,
            update.recovery_delay_seconds,
            source.last_used_at.as_deref().and_then(timestamp_ms),
            Some(catalog),
        )
        .and_then(|prepared| {
            let Some(access) = source.key_access else {
                return Ok(prepared);
            };
            let quota = state
                .store()
                .ok()
                .filter(|_| access.connector.subscription())
                .and_then(|store| {
                    let fence = store.source_refresh_fence(&source.id).ok()?;
                    crate::local_pool::refresh::sources::cached_stats(
                        state,
                        &fence.identity(),
                        &source.base_url,
                    )
                    .and_then(|stats| stats.subscription_quota())
                    .or_else(|| store.saved_plan_blocks(&fence, current_time_ms()))
                })
                .unwrap_or_default();
            prepared
                .bind_key_access(access, quota)
                .map(|prepared| prepared.with_authorization_revision(key.authorization_revision))
        }) {
            Ok(prepared) => prepared,
            Err(error) => {
                let code = match error {
                    RuntimeSourcePrepareError::Protocol(_) => SOURCE_PROTOCOL_INVALID_CODE,
                    RuntimeSourcePrepareError::Configuration(_) => SOURCE_RUNTIME_INVALID_CODE,
                };
                quarantine_source_runtime_error(state, source, code);
                continue;
            }
        };
        if !source_ids.insert(update.source_id) {
            quarantine_source_runtime_error(state, source, SOURCE_RUNTIME_INVALID_CODE);
            continue;
        }
        clear_source_runtime_error(state, source);
        pool_ids.extend(managed_pool_source_id(source, || prepared.is_routable()));
        #[cfg(test)]
        let prepared = match crate::tests::PARTNER_TLS.get() {
            Some(client) => prepared.with_fixture_transport(client.clone()),
            None => prepared,
        };
        sources.push(prepared);
    }
    (sources, pool_ids)
}

struct AdmittedAccounts {
    accounts: Vec<RuntimeChatGptAccount>,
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
    account_records: &[LocalAccountRecord],
    account_credentials: &HashMap<String, Option<Arc<CachedAccountCredential>>>,
    proxy_pool: &ProxyPool,
) -> Result<AdmittedAccounts> {
    let mut accounts = Vec::new();
    let mut refresh_proxies = Vec::new();
    let mut agent_identities = HashMap::new();
    for account in account_records {
        if !settings.account_route_is_selected(&account.account.id) {
            continue;
        }
        let Some(credential) = account_credentials
            .get(&account.account.id)
            .and_then(Option::as_deref)
        else {
            continue;
        };
        let Some(admitted) =
            build_runtime_account(authority, settings, account, credential, proxy_pool)?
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
        refresh_proxies,
        agent_identities,
    })
}

fn build_runtime_account(
    authority: &TokenAuthority,
    settings: &GatewaySettings,
    account: &LocalAccountRecord,
    credential: &CachedAccountCredential,
    proxy_pool: &ProxyPool,
) -> Result<Option<AdmittedRuntimeAccount>> {
    let secret = &credential.stored;
    let permits_pool = account.authorize_grant(secret, AccountAction::Pool).is_ok()
        && credential.facts.permits_pool(account.image_pool_enabled);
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
    let policy = project_runtime_account_policy(account, operational, || permits_pool);
    let refresh_proxy = secret
        .has_oauth()
        .then(|| (account_id.clone(), proxy.clone()));
    let models = account.effective_models().to_vec();
    Ok(Some(AdmittedRuntimeAccount {
        account: RuntimeChatGptAccount {
            oauth_client_kind: secret.oauth_client_kind(),
            source_id: account.account.source_id.clone(),
            chatgpt_account_id: chatgpt_account_id.to_string(),
            chatgpt_user_id: secret.provider_user_id().map(str::to_string),
            device_identity: settings.account_device_identity(&account_id),
            id: account_id,
            responses_url: CODEX_RESPONSES_URL.to_string(),
            basis_points_headers: secret.basis_points_headers().cloned(),
            models,
            policy,
            health: operational.health,
            quota: operational.quota,
            quota_snapshot: account.account.quota.clone(),
            subscription_plan_type: account.account.subscription.plan_type.clone(),
            last_used_at_ms: account.account.last_used_at_ms,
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
