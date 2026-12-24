use super::super::{
    AccountModelInventory, AccountPoolCatalog, ChatGptAccountExecutor, PassiveQuotaState,
    RuntimeHttpClients, RuntimeSourceState, normalized_responses_url, require_runtime_value,
};
use super::AccountRuntimeParts;
use crate::providers::chatgpt::{BASIS_POINTS_RESPONSES_URL, CodexIdentityEnvelope};
use crate::{
    CandidateKind, CandidateQuotaState, Error, ModelRegistry, PoolScheduler, Result,
    RuntimeCandidate, WireApi,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, RwLock};

pub(super) fn build_accounts(
    accounts: super::AccountBuild<'_>,
    options: &super::GatewayRuntimeOptions,
    source_state: &RuntimeSourceState,
    registry: &mut ModelRegistry,
    scheduler: &mut PoolScheduler,
) -> Result<AccountRuntimeParts> {
    if accounts.rows.is_empty() {
        return Ok(AccountRuntimeParts::default());
    }
    let auth = accounts.auth.as_ref().ok_or_else(|| {
        Error::Validation("OAuth accounts require token authority adapters".to_string())
    })?;
    let mut executors = BTreeMap::new();
    let mut passive_quotas = BTreeMap::new();
    let mut team_members = BTreeMap::<String, BTreeSet<String>>::new();
    let now_ms = super::runtime_now_ms();
    for account in accounts.rows {
        require_runtime_value("account candidate id", &account.id)?;
        require_runtime_value("account source id", &account.source_id)?;
        require_runtime_value("ChatGPT account id", &account.chatgpt_account_id)?;
        let endpoint =
            account.execution_endpoint(auth.agent_identities.contains_key(&account.id))?;
        let responses_url = normalized_responses_url(endpoint)?;
        let policy = account.policy.prepare(CandidateKind::OAuthAccount)?;
        if source_state.sources.contains_key(&account.id) || executors.contains_key(&account.id) {
            return Err(Error::Validation(
                "runtime candidate ids must be unique".to_string(),
            ));
        }
        let basis_points_url = normalized_responses_url(BASIS_POINTS_RESPONSES_URL)?;
        passive_quotas.insert(
            account.id.clone(),
            PassiveQuotaState {
                last_persist_hint_ms: account.quota_snapshot.updated_at_ms.unwrap_or_default(),
                snapshot: account.quota_snapshot.clone(),
                dirty: false,
                force_persist: false,
            },
        );
        // OAuth identities must not share an HTTP/2 connection pool. A connection-level
        // failure for one account would otherwise abort concurrent streams on other accounts.
        let previous = accounts
            .reuse
            .filter(|(_, ids)| ids.contains(&account.id))
            .and_then(|(prior, _)| prior.account_state.executors.get(&account.id));
        let clients = if let Some(old) = previous {
            if !Arc::ptr_eq(&auth.token_authority, &old.token_authority)
                || old.chatgpt_account_id != account.chatgpt_account_id
                || old.chatgpt_user_id != account.chatgpt_user_id
                || old.source_id != account.source_id
                || old.transport != account.oauth_client_kind.transport()
                || old.responses_url != responses_url
                || old
                    .clients
                    .proxy
                    .as_ref()
                    .map(crate::ProxyConfig::transport_url)
                    != account
                        .proxy
                        .as_ref()
                        .map(crate::ProxyConfig::transport_url)
            {
                return Err(Error::Validation(
                    "account binding changed during reuse".into(),
                ));
            }
            old.clients.clone()
        } else {
            RuntimeHttpClients::new(account.proxy.as_ref())?
        };
        let identity = CodexIdentityEnvelope::for_account_device(
            &account.chatgpt_account_id,
            &crate::providers::chatgpt::configured_codex_client_version(),
            account.device_identity.clone(),
        )
        .map_err(|message| Error::Validation(message.to_string()))?;
        let inventory = AccountModelInventory::new(&account.models);
        let transport = account.oauth_client_kind.transport();
        let catalog = AccountPoolCatalog::for_transport(
            &inventory.configured_models,
            transport,
            account.subscription_plan_type.as_deref(),
            !options.native_codex_images_only,
        );
        let images_only = catalog.images_only;
        let mut candidate = RuntimeCandidate {
            health: account.health,
            last_used_at: account.last_used_at_ms,
            behavior: Some(Default::default()),
            ..RuntimeCandidate::configured(
                CandidateKind::OAuthAccount,
                account.id.clone(),
                account.source_id.clone(),
                WireApi::Responses,
            )
        };
        candidate.cohort = RuntimeCandidate::account_cohort(
            &candidate.source_id,
            transport.cohort_key(),
            responses_url.as_str(),
        );
        policy.apply(&mut candidate);
        candidate.set_quota_state(CandidateQuotaState::from_classified_snapshot(
            &account.quota_snapshot,
            account.quota,
            now_ms,
            options.quota_stale_after_ms,
        ));
        catalog.publish(&mut candidate, registry);
        let candidate_id = candidate.id.clone();
        scheduler.upsert(candidate);
        team_members
            .entry(account.chatgpt_account_id.trim().to_ascii_lowercase())
            .or_default()
            .insert(candidate_id.clone());
        executors.insert(
            account.id.clone(),
            ChatGptAccountExecutor {
                images_only,
                transport,
                subscription_plan_type: RwLock::new(account.subscription_plan_type),
                id: account.id,
                source_id: account.source_id,
                chatgpt_account_id: account.chatgpt_account_id,
                chatgpt_user_id: account.chatgpt_user_id,
                basis_points_headers: account.basis_points_headers,
                proxy_timezone: RwLock::new(account.proxy_timezone),
                identity,
                device_identity: account.device_identity,
                responses_url,
                basis_points_url,
                model_inventory: RwLock::new(inventory),
                image_bridge_revision: previous
                    .map(|old| old.image_bridge_revision.clone())
                    .unwrap_or_else(|| Arc::new(AtomicU64::new(0))),
                token_authority: auth.token_authority.clone(),
                refresh_adapter: auth.refresh_adapter.clone(),
                persistence_adapter: auth.persistence_adapter.clone(),
                refresh_skew_ms: auth.refresh_skew_ms,
                clients,
                active: AtomicBool::new(true),
                agent_identity: RwLock::new(auth.agent_identities.get(&candidate_id).cloned()),
                agent_identity_revision: AtomicU64::new(0),
                agent_task_lock: tokio::sync::Mutex::new(()),
                basis_points_access: RwLock::new(None),
                basis_points_access_refresh: Arc::new(tokio::sync::Mutex::new(())),
                routing_cookies: super::super::routing_cookies::RoutingCookies::default(),
            },
        );
    }
    Ok(AccountRuntimeParts {
        executors,
        passive_quotas,
        team_members,
    })
}
