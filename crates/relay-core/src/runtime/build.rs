use super::{
    ChatGptAccountExecutor, GatewayRuntimeOptions, PassiveQuotaState, RuntimeHttpClients,
    RuntimeKey, RuntimeSource, RuntimeSourceState, all_native_wire_apis,
    client_wire_apis_to_native, model_rules, normalize_client_wire_api, normalize_prefix,
    normalized_set,
};
use super::{
    GatewayRuntime, LocalGatewayKey, NEXT_ACTIVITY_RUNTIME_ID, ProviderSource, RuntimeControl,
    RuntimeLocalKey, RuntimeModelState, RuntimeSessionState, UsageCallback, runtime_now_ms,
};
use crate::protocol::ClientWireApi;
use crate::providers::chatgpt::{RuntimeChatGptAccount, RuntimeChatGptAuth};
use crate::{
    CandidateHealth, CandidateKind, CandidateQuota, CandidateScope, Error, ModelRegistry,
    ModelRules, PoolScheduler, Result, RuntimeCandidate, RuntimeMixedLocalKey, SourceConnector,
};
use ring::{hmac, rand::SystemRandom};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, RwLock};

mod accounts;
mod keys;
mod sources;
use keys::build_keys;
use sources::build_sources;
#[derive(Clone, Copy)]
pub(super) enum ReachabilityRequirement {
    RequireReachable,
    AllowUnroutable,
}

pub(super) struct AccountRuntimeParts {
    pub(super) executors: BTreeMap<String, ChatGptAccountExecutor>,
    pub(super) passive_quotas: BTreeMap<String, PassiveQuotaState>,
    pub(super) team_members: BTreeMap<String, BTreeSet<String>>,
}

struct ConfiguredKeyRule {
    enabled: bool,
    scope: CandidateScope,
    model_rules: ModelRules,
    client_wire_apis: Option<Vec<ClientWireApi>>,
}

pub(super) struct KeyRuntimeParts {
    pub(super) runtime_keys: Vec<RuntimeKey>,
    configured_rules: Vec<ConfiguredKeyRule>,
}

pub(super) fn validate_runtime_options(options: &GatewayRuntimeOptions) -> Result<()> {
    if let Some(policy) = &options.pool_routing {
        policy
            .validate_activation()
            .map_err(|message| Error::Validation(message.into()))?;
    }
    if !u8::try_from(options.max_retry_candidates)
        .is_ok_and(crate::protocol::max_retry_candidates_in_range)
    {
        return Err(Error::Validation(
            "max retry candidates must be between 1 and 8".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn configure_scheduler(options: &GatewayRuntimeOptions) -> Result<PoolScheduler> {
    let mut scheduler = PoolScheduler::new();
    scheduler.set_quota_stale_after_ms(options.quota_stale_after_ms);
    Ok(scheduler)
}

pub(super) fn validate_reachability(
    requirement: ReachabilityRequirement,
    sources: &RuntimeSourceState,
    accounts: &AccountRuntimeParts,
    keys: &KeyRuntimeParts,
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
    if !keys.runtime_keys.iter().any(|key| key.enabled) {
        return Err(Error::Validation(
            "at least one enabled gateway credential is required".to_string(),
        ));
    }
    let has_usable_key = keys
        .configured_rules
        .iter()
        .filter(|rule| rule.enabled)
        .any(|rule| {
            let allowed_protocols = rule
                .client_wire_apis
                .as_deref()
                .map_or_else(all_native_wire_apis, client_wire_apis_to_native);
            scheduler.candidates().any(|candidate| {
                candidate.models.iter().any(|model| {
                    rule.model_rules.allows(model)
                        && candidate.is_configured(model, &allowed_protocols, &rule.scope)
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
        };
        let wire = source.wire_api;
        let mut source = RuntimeSource::unrestricted(source);
        source.protocol_config.endpoint_hint = Some(wire);
        Self::build(
            vec![source],
            Vec::new(),
            Vec::new(),
            None,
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
    /// temporarily unroutable.
    ///
    /// Desktop source and pool mutations can validly remove the final
    /// candidate. In that state the gateway must keep authenticating its
    /// gateway credentials and return an empty catalog instead of preventing the
    /// mutation from committing. Authentication, catalog visibility, and
    /// per-request candidate selection remain unchanged; callers validating a
    /// new configuration must use [`Self::from_mixed_pool`] instead.
    pub fn from_mixed_pool_allow_unroutable(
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
        mut options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<Self> {
        validate_runtime_options(&options)?;
        let mut model_state = RuntimeModelState::from_options(&mut options)?;

        let clients = RuntimeHttpClients::new(None)?;
        let mut scheduler = configure_scheduler(&options)?;
        let registry = model_state
            .registry
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let reference_catalog = options
            .model_metadata_catalog
            .as_ref()
            .map(|handle| handle.snapshot());
        let source_state = build_sources(
            sources,
            registry,
            &mut scheduler,
            reference_catalog.as_deref(),
        )?;
        let account_parts = accounts::build_accounts(
            accounts,
            account_auth.as_ref(),
            options.native_codex_images_only,
            &source_state,
            registry,
            &mut scheduler,
        )?;
        // All callers use pool rotation. Older settings migrate once to the
        // same explicit policy used by desktop and server.
        let policy = options
            .pool_routing
            .clone()
            .unwrap_or_else(|| scheduler.migrated_pool_routing());
        scheduler.set_pool_routing(policy)?;
        // The verifier and its key never leave this runtime; clients keep the same tokens.
        let key_mac = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| Error::Validation("could not initialize gateway authentication".into()))?;
        let key_parts = build_keys(keys, &key_mac)?;
        validate_reachability(
            reachability_requirement,
            &source_state,
            &account_parts,
            &key_parts,
            &scheduler,
        )?;

        let affinity_store = options.response_affinity_store.clone();
        let continuation_state = options.continuation_state.clone().unwrap_or_default();
        if let Some(store) = affinity_store.as_ref() {
            let now_ms = runtime_now_ms();
            if let Ok(bindings) = store.load(now_ms) {
                for binding in bindings {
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
            account_state: super::provider_state::RuntimeAccountState {
                executors: account_parts.executors,
                access_prefetch: Arc::new(tokio::sync::Mutex::new(())),
                team_members: account_parts.team_members,
                team_breaker_recent: Mutex::new(BTreeMap::new()),
                team_breaker_callback: Arc::new(Mutex::new(Arc::new(|_| {}))),
                passive_quotas: Mutex::new(account_parts.passive_quotas),
            },
            key_mac,
            keys: key_parts.runtime_keys,
            model_state,
            scheduler: Arc::new(Mutex::new(scheduler)),
            candidate_availability: Arc::default(),
            admission: Mutex::default(),
            provider_metadata: super::provider_state::RuntimeProviderMetadata::new(
                options.model_metadata_catalog.clone(),
            ),
            continuation_state,
            session_state: RuntimeSessionState::default(),
            control: RuntimeControl::default(),
            max_retry_candidates: std::sync::atomic::AtomicUsize::new(options.max_retry_candidates),
            quota_stale_after_ms: options.quota_stale_after_ms,
            default_service_tier_value: AtomicU8::new(options.default_service_tier.atomic_value()),
            response_affinity_store: affinity_store,
            activity_callback: Arc::new(Mutex::new(Arc::new(|_| {}))),
            activity_runtime_id: NEXT_ACTIVITY_RUNTIME_ID.fetch_add(1, Ordering::Relaxed),
            activity_revision: Arc::new(AtomicU64::new(0)),
            usage,
        })
    }
}
