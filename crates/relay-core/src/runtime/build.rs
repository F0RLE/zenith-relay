use super::{
    ChatGptAccountExecutor, GatewayRuntimeOptions, PassiveQuotaState, RuntimeHttpClients,
    RuntimeKey, RuntimeSource, RuntimeSourceState,
};
use super::{
    GatewayRuntime, LocalGatewayKey, NEXT_ACTIVITY_RUNTIME_ID, ProviderSource, RuntimeControl,
    RuntimeLocalKey, RuntimeModelState, RuntimeSessionState, UsageCallback, runtime_now_ms,
};
use crate::providers::chatgpt::{RuntimeChatGptAccount, RuntimeChatGptAuth};
use crate::scheduler::ValidatedPoolRoutingPolicy;
use crate::{Error, PoolScheduler, Result, RuntimeMixedLocalKey};
use ring::{hmac, rand::SystemRandom};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, RwLock};

mod accounts;
mod keys;
mod revision;
mod sources;
use keys::build_keys;
pub(super) use revision::DetachedGraph;
pub use revision::PreparedAccountRevision;
use sources::build_sources;
pub use sources::{PreparedRuntimeSource, RuntimeSourcePrepareError};

#[derive(Clone, Copy)]
pub(super) enum ReachabilityRequirement {
    RequireReachable,
    AllowUnroutable,
}

#[derive(Default)]
pub(super) struct AccountRuntimeParts {
    pub(super) executors: BTreeMap<String, ChatGptAccountExecutor>,
    pub(super) passive_quotas: BTreeMap<String, PassiveQuotaState>,
    pub(super) team_members: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default)]
struct AccountBuild<'a> {
    rows: Vec<RuntimeChatGptAccount>,
    auth: Option<RuntimeChatGptAuth>,
    reuse: Option<(&'a GatewayRuntime, &'a BTreeSet<String>)>,
}

fn validate_reachability(
    requirement: ReachabilityRequirement,
    sources: &RuntimeSourceState,
    accounts: &AccountRuntimeParts,
    keys: &[RuntimeKey],
    scheduler: &PoolScheduler,
) -> Result<()> {
    if !matches!(requirement, ReachabilityRequirement::RequireReachable) {
        return Ok(());
    }
    if sources.sources.is_empty() && accounts.executors.is_empty() {
        return Err(Error::Validation(
            "at least one provider source or OAuth account is required".to_string(),
        ));
    }
    if !keys.iter().any(|key| key.enabled) {
        return Err(Error::Validation(
            "at least one enabled gateway credential is required".to_string(),
        ));
    }
    let has_usable_key = keys.iter().filter(|key| key.enabled).any(|key| {
        let access = &key.access;
        let scope = access.scope_read();
        scheduler.candidates().any(|candidate| {
            candidate.models.iter().any(|model| {
                access.model_rules.allows(model)
                    && candidate.is_configured(model, access.client_protocols(), scope.candidates())
            })
        })
    });
    if !has_usable_key {
        return Err(Error::Validation(
            "no enabled gateway credential can reach a configured source candidate".to_string(),
        ));
    }
    Ok(())
}

impl GatewayRuntime {
    pub(crate) fn hosted_text_source(source: ProviderSource) -> Result<Self> {
        let member = crate::PoolRoutingMember {
            kind: crate::PoolMemberKind::Source,
            id: source.id.clone(),
            weight: 1,
            max_concurrency: 1,
            requests_per_minute: 0,
        };
        Self::build_from_sources(
            [PreparedRuntimeSource::hosted_text(source)],
            AccountBuild::default(),
            Vec::new(),
            ReachabilityRequirement::AllowUnroutable,
            GatewayRuntimeOptions {
                max_retry_candidates: 1,
                pool_routing: Some(crate::PoolRoutingPolicy {
                    members: vec![member],
                    ..Default::default()
                }),
                ..Default::default()
            },
            Arc::new(|_| {}),
        )
    }

    pub fn new(
        source: ProviderSource,
        local_key: LocalGatewayKey,
        usage: UsageCallback,
    ) -> Result<Self> {
        Self::from_pool(
            vec![RuntimeSource::unrestricted(source)],
            vec![RuntimeLocalKey::unrestricted(local_key)],
            GatewayRuntimeOptions::default(),
            usage,
        )
    }

    pub fn from_pool(
        sources: Vec<RuntimeSource>,
        keys: Vec<RuntimeLocalKey>,
        options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<Self> {
        Self::build(
            sources,
            Vec::new(),
            keys.into_iter().map(Into::into).collect(),
            None,
            ReachabilityRequirement::RequireReachable,
            options,
            usage,
        )
    }

    pub fn from_mixed_pool(
        sources: Vec<RuntimeSource>,
        accounts: Vec<RuntimeChatGptAccount>,
        keys: Vec<RuntimeMixedLocalKey>,
        account_auth: RuntimeChatGptAuth,
        options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<Self> {
        Self::build(
            sources,
            accounts,
            keys,
            Some(account_auth),
            ReachabilityRequirement::RequireReachable,
            options,
            usage,
        )
    }

    /// Builds a locally managed gateway while its persisted configuration is
    /// temporarily unroutable. The host can inspect each prepared source
    /// before assigning key scopes without resolving its routes again.
    ///
    /// Desktop source and pool mutations can validly remove the final
    /// candidate. In that state the gateway must keep authenticating its
    /// gateway credentials and return an empty catalog instead of preventing the
    /// mutation from committing. Authentication, catalog visibility, and
    /// per-request candidate selection remain unchanged; callers validating a
    /// new configuration must use [`Self::from_mixed_pool`] instead.
    pub fn from_mixed_pool_allow_unroutable(
        sources: Vec<PreparedRuntimeSource>,
        accounts: Vec<RuntimeChatGptAccount>,
        keys: Vec<RuntimeMixedLocalKey>,
        account_auth: RuntimeChatGptAuth,
        options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<Self> {
        Self::build_from_sources(
            sources.into_iter().map(Ok),
            AccountBuild {
                rows: accounts,
                auth: Some(account_auth),
                reuse: None,
            },
            keys,
            ReachabilityRequirement::AllowUnroutable,
            options,
            usage,
        )
    }

    pub(super) fn build(
        sources: Vec<RuntimeSource>,
        accounts: Vec<RuntimeChatGptAccount>,
        keys: Vec<RuntimeMixedLocalKey>,
        account_auth: Option<RuntimeChatGptAuth>,
        reachability_requirement: ReachabilityRequirement,
        options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<Self> {
        let reference_catalog = options
            .model_metadata_catalog
            .as_ref()
            .map(|handle| handle.snapshot());
        Self::build_from_sources(
            sources.into_iter().map(|source| {
                source
                    .prepare(reference_catalog.as_deref())
                    .map_err(Error::from)
            }),
            AccountBuild {
                rows: accounts,
                auth: account_auth,
                reuse: None,
            },
            keys,
            reachability_requirement,
            options,
            usage,
        )
    }

    fn build_from_sources(
        sources: impl IntoIterator<Item = Result<PreparedRuntimeSource>>,
        accounts: AccountBuild<'_>,
        keys: Vec<RuntimeMixedLocalKey>,
        reachability_requirement: ReachabilityRequirement,
        mut options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<Self> {
        let pool_routing = options
            .pool_routing
            .take()
            .map(ValidatedPoolRoutingPolicy::try_from)
            .transpose()?;
        super::settings::validate_max_retry_candidates(options.max_retry_candidates)?;
        let mut model_state = RuntimeModelState::from_options(&mut options)?;

        let clients = RuntimeHttpClients::new(None)?;
        let mut scheduler = PoolScheduler::new();
        scheduler.rotate_mixed_supply = options.rotate_mixed_supply;
        scheduler.set_quota_stale_after_ms(options.quota_stale_after_ms);
        let registry = model_state
            .registry
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let source_state = build_sources(sources, registry, &mut scheduler)?;
        let account_parts =
            accounts::build_accounts(accounts, &options, &source_state, registry, &mut scheduler)?;
        // All callers use pool rotation. Older settings migrate once to the
        // same explicit policy used by desktop and server.
        if let Some(policy) = pool_routing {
            scheduler.apply_pool_routing(policy);
        } else {
            scheduler.set_pool_routing(scheduler.migrated_pool_routing())?;
        }
        // The verifier and its key never leave this runtime; clients keep the same tokens.
        let key_mac = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| Error::Validation("could not initialize gateway authentication".into()))?;
        let keys = build_keys(keys, &key_mac)?;
        validate_reachability(
            reachability_requirement,
            &source_state,
            &account_parts,
            &keys,
            &scheduler,
        )?;

        let affinity_store = options.response_affinity_store.clone();
        let continuation_state = options.continuation_state.clone().unwrap_or_default();
        if let Some(store) = affinity_store.as_ref() {
            let now_ms = runtime_now_ms();
            if let Ok(bindings) = store.load(now_ms) {
                for binding in bindings {
                    if binding.key.starts_with("messages-thread:") {
                        // A route/settings commitment, never a scheduler candidate.
                        // Look it up at admission and again at dispatch.
                        continue;
                    }
                    if binding.key.starts_with("route:") {
                        if binding.candidate_id.len() == 64
                            && binding
                                .candidate_id
                                .bytes()
                                .all(|byte| byte.is_ascii_hexdigit())
                        {
                            let mut routes = crate::poison::mutex(&continuation_state.routes);
                            if routes.get_with_expiry(&binding.key, now_ms).is_none() {
                                routes.restore(
                                    binding.key,
                                    binding.candidate_id,
                                    binding.expires_at_ms,
                                    now_ms,
                                );
                            }
                        } else {
                            let _ = store.delete(&binding.key);
                        }
                        continue;
                    }
                    let owner = if scheduler.candidate(&binding.candidate_id).is_some() {
                        Some(binding.candidate_id.clone())
                    } else {
                        None
                    };
                    let Some(owner) = owner else {
                        let _ = store.delete(&binding.key);
                        continue;
                    };
                    let restored = if binding.key.starts_with("cache:")
                        || binding.key.starts_with("session:")
                    {
                        scheduler.restore_prompt_affinity(
                            binding.key.clone(),
                            &owner,
                            binding.expires_at_ms,
                            now_ms,
                        )
                    } else {
                        scheduler.restore_response_affinity(
                            binding.key.clone(),
                            &owner,
                            binding.expires_at_ms,
                            now_ms,
                        )
                    };
                    if !restored {
                        let _ = store.delete(&binding.key);
                    }
                }
            }
        }

        Ok(Self {
            diagnostics_enabled: options.diagnostics_enabled,
            rotation_debug: options.rotation_debug.clone(),
            tool_policy: RwLock::new(options.tool_policy.clone()),
            clients,
            http3: super::http3::Http3Transport::new(),
            http_recovery: super::http_recovery::HttpRecovery::default(),
            source_state,
            muse_rejected: Default::default(),
            account_state: super::provider_state::RuntimeAccountState {
                executors: account_parts.executors,
                access_prefetch: Arc::new(tokio::sync::Mutex::new(())),
                team_members: account_parts.team_members,
                team_breaker_recent: Mutex::new(BTreeMap::new()),
                team_breaker_callback: Arc::new(Mutex::new(Arc::new(|_| {}))),
                passive_quotas: Mutex::new(account_parts.passive_quotas),
            },
            key_mac,
            keys,
            model_state,
            scheduler: Arc::new(Mutex::new(scheduler)),
            detached: Default::default(),
            candidate_availability: Arc::default(),
            admission: Arc::default(),
            provider_metadata: super::provider_state::RuntimeProviderMetadata::new(
                options.model_metadata_catalog.clone(),
            ),
            continuation_state,
            session_state: RuntimeSessionState::default(),
            control: RuntimeControl::new(options.request_policy, options.route_recovery_enabled),
            preserve_oauth_request_ownership: options.preserve_oauth_request_ownership,
            max_retry_candidates: std::sync::atomic::AtomicUsize::new(options.max_retry_candidates),
            quota_stale_after_ms: options.quota_stale_after_ms,
            default_service_tier_value: AtomicU8::new(options.default_service_tier.atomic_value()),
            response_affinity_store: affinity_store,
            activity_callback: Arc::new(Mutex::new(Arc::new(|_| {}))),
            siwc_quota_callback: Arc::new(Mutex::new(Arc::new(|_, _| {}))),
            activity_runtime_id: NEXT_ACTIVITY_RUNTIME_ID.fetch_add(1, Ordering::Relaxed),
            activity_revision: Arc::new(AtomicU64::new(0)),
            usage,
        })
    }
}
