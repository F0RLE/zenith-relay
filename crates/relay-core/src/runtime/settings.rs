//! Operator controls for one running gateway: tools, routing, tiers, and account transport.

use super::*;
use crate::scheduler::ValidatedPoolRoutingPolicy;
use crate::usage::workload::CodexUsageTask;
use std::borrow::Cow;

pub(super) fn validate_max_retry_candidates(count: usize) -> Result<()> {
    if !u8::try_from(count).is_ok_and(crate::protocol::max_retry_candidates_in_range) {
        return Err(Error::Validation(
            "max retry candidates must be between 1 and 8".into(),
        ));
    }
    Ok(())
}

impl GatewayRuntime {
    pub(crate) fn diagnostics_enabled(&self) -> bool {
        (self.diagnostics_enabled)()
    }

    pub(crate) fn apply_request_timezone(&self, candidate_id: &str, body: &mut Value) {
        if let Some(timezone) = self.request_timezone(candidate_id) {
            crate::request_timezone::rewrite_request_timezone(body, &timezone);
        }
    }

    pub(crate) fn request_timezone(&self, candidate_id: &str) -> Option<String> {
        let account = self.account_state.executors.get(candidate_id)?;
        let proxy_timezone = crate::poison::read(&account.proxy_timezone);
        proxy_timezone
            .as_ref()
            .and_then(|evidence| evidence.current(crate::unix_time_ms()))
            .map(str::to_owned)
    }

    /// Proxy checks update future account requests without rebuilding the
    /// gateway or interrupting an in-flight response. Host mutation guards
    /// serialize this with proxy reassignment and runtime replacement.
    pub fn set_account_proxy_timezone(
        &self,
        account_id: &str,
        timezone: Option<crate::request_timezone::ProxyTimezone>,
    ) -> Result<()> {
        if timezone
            .as_ref()
            .is_some_and(|evidence| !crate::is_valid_timezone(&evidence.timezone))
        {
            return Err(Error::Validation("invalid proxy timezone".into()));
        }
        if let Some(account) = self.account_state.executors.get(account_id) {
            *crate::poison::write(&account.proxy_timezone) = timezone;
        }
        Ok(())
    }

    /// Whether this account's transport is bound to a proxy. A bound proxy
    /// never falls back to a direct route, so connect failures pause the
    /// account instead of being counted as provider instability.
    pub(crate) fn account_uses_proxy(&self, candidate_id: &str) -> bool {
        self.account_state
            .executors
            .get(candidate_id)
            .is_some_and(|account| account.clients.proxy.is_some())
    }

    /// Pause or resume one account after a proxy observation. Returns whether
    /// the scheduler health state changed.
    pub fn set_account_proxy_availability(&self, account_id: &str, usable: bool) -> bool {
        let changed = {
            let mut scheduler = self.lock_scheduler();
            if usable {
                scheduler.resume_from_proxy_pause(account_id)
            } else {
                scheduler.pause_for_proxy_failure(account_id)
            }
        };
        if changed {
            self.candidate_availability.notify_waiters();
        }
        changed
    }

    /// Installs a lightweight observer for request start/end activity.
    /// The callback carries only routing identifiers and live counts; request
    /// data and provider responses never cross the host boundary.
    pub fn set_activity_callback(
        &self,
        callback: impl Fn(RuntimeActivitySnapshot) + Send + Sync + 'static,
    ) {
        if let Ok(mut callback_slot) = self.activity_callback.lock() {
            *callback_slot = Arc::new(callback);
        }
    }

    /// A current SIWC refusal is a hint to check linked readers, not a quota
    /// observation. Hosts resolve the candidate or physical member in their own scope.
    pub fn set_siwc_quota_callback(&self, callback: impl Fn(&str, &str) + Send + Sync + 'static) {
        *crate::poison::mutex(&self.siwc_quota_callback) = Arc::new(callback);
    }

    pub(crate) fn notify_siwc_quota_refusal(&self, lease: &CandidateLease) {
        let callback = crate::poison::mutex(&self.siwc_quota_callback).clone();
        callback(lease.candidate_id(), &lease.member_key);
    }

    /// Installs the host-specific persistence hook for Team breaker siblings.
    /// The callback receives only candidate ids; local and server pools keep
    /// their own account stores and may persist the block independently.
    pub fn set_chatgpt_team_breaker_callback(
        &self,
        callback: impl Fn(Vec<String>) + Send + Sync + 'static,
    ) {
        if let Ok(mut callback_slot) = self.account_state.team_breaker_callback.lock() {
            *callback_slot = Arc::new(callback);
        }
    }

    pub fn codex_background_tasks_enabled(&self) -> bool {
        self.control.codex_background_tasks_enabled()
    }

    /// Requests snapshot this value once. Hot updates never rebuild the
    /// listener or change an already admitted request's policy during retry.
    pub fn tool_policy(&self) -> crate::ToolPolicy {
        crate::poison::read(&self.tool_policy).clone()
    }

    pub fn set_tool_policy(&self, policy: crate::ToolPolicy) {
        *crate::poison::write(&self.tool_policy) = policy;
    }

    pub fn set_codex_background_tasks_enabled(&self, enabled: bool) {
        self.control.set_codex_background_tasks_enabled(enabled);
    }

    pub fn codex_memory_enabled(&self, stage: CodexMemoryStage) -> bool {
        self.control.codex_memory_enabled(stage)
    }

    pub fn set_codex_memory_enabled(&self, stage: CodexMemoryStage, enabled: bool) {
        self.control.set_codex_memory_enabled(stage, enabled);
    }

    pub fn codex_websockets_enabled(&self) -> bool {
        self.control.codex_websockets_enabled()
    }

    pub fn set_codex_websockets_enabled(&self, enabled: bool) {
        self.control.set_codex_websockets_enabled(enabled);
    }

    pub fn block_degraded_routes_enabled(&self) -> bool {
        self.control.block_degraded_routes_enabled()
    }

    pub fn set_block_degraded_routes_enabled(&self, enabled: bool) {
        self.control.set_block_degraded_routes_enabled(enabled);
    }

    /// Internal downgrade ids stay ordinary missing models while this is off.
    pub(crate) fn effective_upstream_category<'a>(&self, category: &'a str) -> &'a str {
        if category == crate::error_codes::UPSTREAM_ROUTE_DEGRADED
            && !self.block_degraded_routes_enabled()
        {
            crate::error_codes::UPSTREAM_MODEL_NOT_FOUND
        } else {
            category
        }
    }

    pub(crate) fn degraded_route_blocked(&self, model: &str) -> bool {
        self.block_degraded_routes_enabled() && crate::is_degraded_route_model(model)
    }

    pub fn route_recovery_enabled(&self) -> bool {
        self.control.route_recovery_enabled()
    }

    pub fn set_route_recovery_enabled(&self, enabled: bool) {
        self.control.set_route_recovery_enabled(enabled);
        self.candidate_availability.notify_waiters();
    }

    /// The bounded retry window for gateway requests without persistent route
    /// recovery. It starts at the first replay-safe rejection, not dispatch.
    pub fn route_recovery_window_ms(&self) -> u64 {
        self.control.route_recovery_window_ms()
    }

    pub fn set_route_recovery_window_ms(&self, window_ms: u64) {
        self.control.set_route_recovery_window_ms(window_ms);
        self.candidate_availability.notify_waiters();
    }

    pub(crate) fn mark_request_origin(&self, request_id: &str, origin: &'static CodexUsageTask) {
        self.control.mark_request_origin(request_id, origin);
    }

    pub(crate) fn request_origin(&self, request_id: &str) -> Option<&'static CodexUsageTask> {
        self.control.request_origin(request_id)
    }

    pub(crate) fn block_codex_background_if_disabled(
        &self,
        request_id: &str,
        local_key_id: &str,
        requested_model: &str,
        transport: crate::UsageTransport,
        kind: CodexBackgroundTask,
    ) -> bool {
        self.control.block_codex_background_if_disabled(
            &self.usage,
            request_id,
            local_key_id,
            requested_model,
            transport,
            kind,
        )
    }

    pub fn set_pool_routing_policy(
        &self,
        policy: crate::PoolRoutingPolicy,
        max_retry_candidates: u8,
    ) -> Result<()> {
        self.set_pool_routing_policy_with_key_scopes(policy, max_retry_candidates, &[])?;
        Ok(())
    }

    /// Apply host membership and the corresponding internal key scopes as one
    /// routing transaction. A final dispatch holds scope -> scheduler locks;
    /// taking them in the same order here prevents a send in the gap between
    /// replacing the policy and revoking a removed member's key permission.
    /// Missing keys abort without changing either the policy or any scope.
    pub fn set_pool_routing_policy_with_key_scopes(
        &self,
        policy: crate::PoolRoutingPolicy,
        max_retry_candidates: u8,
        key_scopes: &[(String, CandidateScope)],
    ) -> Result<bool> {
        let policy = ValidatedPoolRoutingPolicy::try_from(policy)?;
        let max_retry_candidates = usize::from(max_retry_candidates);
        validate_max_retry_candidates(max_retry_candidates)?;
        let mut sorted_scope_updates = key_scopes.iter().collect::<Vec<_>>();
        sorted_scope_updates
            .sort_by(|(left_key_id, _), (right_key_id, _)| left_key_id.cmp(right_key_id));
        let mut seen_key_ids = BTreeSet::new();
        let mut keys_to_update = Vec::with_capacity(sorted_scope_updates.len());
        for (key_id, requested_scope) in sorted_scope_updates {
            if !seen_key_ids.insert(key_id) {
                return Err(Error::Validation(
                    "duplicate gateway key scope update".into(),
                ));
            }
            let Some(key) = self.enabled_key(key_id) else {
                return Ok(false);
            };
            keys_to_update.push((key, requested_scope));
        }
        let mut locked_key_scopes = keys_to_update
            .into_iter()
            .map(|(key, scope)| (key.access.scope_write(), scope))
            .collect::<Vec<_>>();
        let mut scheduler = self.lock_scheduler();
        scheduler.apply_pool_routing(policy);
        self.max_retry_candidates
            .store(max_retry_candidates, Ordering::Relaxed);
        for (existing_scope, requested_scope) in &mut locked_key_scopes {
            existing_scope.update(Cow::Borrowed(requested_scope));
        }
        drop(scheduler);
        drop(locked_key_scopes);
        self.candidate_availability.notify_waiters();
        Ok(true)
    }

    pub(crate) fn source_recovery_delay_ms(&self, candidate_id: &str) -> Option<u64> {
        crate::poison::mutex(&self.source_state.recovery_delays_ms)
            .get(candidate_id)
            .copied()
    }

    pub(crate) fn candidate_behavior(
        &self,
        candidate_id: &str,
    ) -> Option<crate::providers::client_profile::BehaviorProfile> {
        self.lock_scheduler()
            .candidate(candidate_id)
            .and_then(|candidate| candidate.behavior)
    }

    pub fn set_default_service_tier(&self, tier: DefaultServiceTier) {
        self.default_service_tier_value
            .store(tier.atomic_value(), Ordering::Relaxed);
    }

    pub(crate) fn default_service_tier(&self) -> DefaultServiceTier {
        DefaultServiceTier::from_atomic_value(
            self.default_service_tier_value.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn model_effective_service_tier(&self, model: &str) -> DefaultServiceTier {
        let requested = crate::poison::mutex(&self.model_state.service_tier_overrides)
            .get(&crate::model_id_key(model))
            .copied()
            .unwrap_or_else(|| self.default_service_tier());
        self.project_service_tier_for_model(model, requested)
    }

    /// A host replaces this runtime's routing graph without waiting for
    /// already-served streams to finish. Serialize retirement with final rotation
    /// dispatch, then wake admissions so they do not wait on dead capacity.
    pub fn retire_for_replacement(&self) {
        self.lock_scheduler().retire_for_replacement();
        self.session_state.retired.notify_waiters();
        self.candidate_availability.notify_waiters();
    }

    /// Same-listener replacement only. The host serializes publication and
    /// keeps the new router private until the handoff finishes.
    pub fn retire_into_replacement(&self, next: &Self) {
        let incidents = {
            let mut scheduler = self.lock_scheduler();
            if scheduler.is_retired() {
                return;
            }
            scheduler.retire_for_replacement();
            scheduler.siwc_incidents(runtime_now_ms())
        };
        if self.diagnostics_enabled() {
            self.session_state
                .siwc_sockets
                .observe_replacement(&self.continuation_state.socket_observations);
        }
        self.session_state.retired.notify_waiters();
        self.candidate_availability.notify_waiters();
        for incident in incidents {
            let id = &incident.id;
            let (Some(old), Some(new)) = (
                self.account_state.executors.get(id),
                next.account_state.executors.get(id),
            ) else {
                continue;
            };
            if old.transport != AccountTransport::Siwc
                || new.transport != old.transport
                || !Arc::ptr_eq(&old.token_authority, &new.token_authority)
                || old.source_id != new.source_id
                || old.chatgpt_account_id != new.chatgpt_account_id
                || old.chatgpt_user_id != new.chatgpt_user_id
                || old.responses_url != new.responses_url
                || self.request_proxy(id).map(ProxyConfig::transport_url)
                    != next.request_proxy(id).map(ProxyConfig::transport_url)
            {
                continue;
            }
            // Never acquire an authorization guard under the scheduler lock.
            let revision = incident.revision.clone();
            if let Some(_guard) = revision.guard() {
                next.lock_scheduler().restore_siwc_incident(incident);
            }
        }
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.lock_scheduler().is_retired()
    }

    pub(crate) async fn wait_for_retirement(&self) {
        // Subscribe first: replacement can race the transition to idle.
        let retired = self.session_state.retired.notified();
        if !self.is_retired() {
            retired.await;
        }
    }
}
