use super::super::{GatewayRuntime, runtime_now_ms};
use crate::{CandidateHealth, CandidateKind, CandidateScope};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

struct RuntimeOrderProjection {
    scheduler: crate::PoolScheduler,
    hidden_models: BTreeSet<String>,
    runtime_id: u64,
    activity_revision: u64,
}

impl RuntimeOrderProjection {
    fn capture(runtime: &GatewayRuntime) -> Self {
        let scheduler = runtime.lock_scheduler();
        Self {
            scheduler: scheduler.clone(),
            hidden_models: crate::poison::read(&runtime.model_state.hidden_models).clone(),
            runtime_id: runtime.activity_runtime_id,
            // Admission and release advance this revision under the same lock.
            // Preview must not acknowledge events newer than its cloned state.
            activity_revision: runtime.activity_revision.load(Ordering::Acquire),
        }
    }

    fn into_order(
        self,
        scope: &CandidateScope,
        models: &crate::ModelRules,
        protocols: &[crate::WireApi],
        now_ms: u64,
    ) -> Vec<crate::CandidateRuntimeSnapshot> {
        // Global exact visibility intersects key rules; merging deny lists can
        // turn a closed allow list into a legacy partial checkbox snapshot.
        let order = self.scheduler.into_runtime_order(
            scope,
            |model| {
                models.allows(model) && !self.hidden_models.contains(&crate::model_id_key(model))
            },
            protocols,
            now_ms,
        );
        Self::stamp(order, self.runtime_id, self.activity_revision)
    }

    fn into_statuses(self, now_ms: u64) -> Vec<crate::CandidateRuntimeSnapshot> {
        let statuses = self.scheduler.into_runtime_statuses(
            &CandidateScope::default(),
            |model| !self.hidden_models.contains(&crate::model_id_key(model)),
            &crate::WireApi::ALL_NATIVE,
            now_ms,
        );
        Self::stamp(statuses, self.runtime_id, self.activity_revision)
    }

    fn stamp(
        mut rows: Vec<crate::CandidateRuntimeSnapshot>,
        runtime_id: u64,
        activity_revision: u64,
    ) -> Vec<crate::CandidateRuntimeSnapshot> {
        for candidate in &mut rows {
            candidate.runtime_id = runtime_id;
            candidate.activity_revision = activity_revision;
        }
        rows
    }
}

impl GatewayRuntime {
    /// Route presence in this runtime, independent of pool membership and health.
    pub fn has_configured_source_route(&self, source_id: &str) -> bool {
        self.source_state.candidate(source_id).is_some()
    }

    /// Builds a scope from all healthy pool protocols without reopening secrets
    /// or replacing a runtime that owns active streams. Request admission still
    /// filters candidates by the caller's selected wire API.
    pub fn active_pool_scope(
        &self,
        allowed_source_ids: &BTreeSet<String>,
        allowed_account_ids: &BTreeSet<String>,
    ) -> CandidateScope {
        let mut source_ids = BTreeSet::new();
        let mut account_ids = BTreeSet::new();
        for candidate in self.lock_scheduler().candidates() {
            if !candidate.enabled || candidate.draining || !candidate.secret_available {
                continue;
            }
            match candidate.kind {
                CandidateKind::ApiSource if allowed_source_ids.contains(&candidate.source_id) => {
                    source_ids.insert(candidate.source_id.clone());
                }
                CandidateKind::OAuthAccount => {
                    if let Some(account_id) = candidate
                        .account_id
                        .as_ref()
                        .filter(|account_id| allowed_account_ids.contains(*account_id))
                    {
                        account_ids.insert(account_id.clone());
                    }
                }
                _ => {}
            }
        }
        CandidateScope {
            source_ids: Some(source_ids),
            account_ids: Some(account_ids),
            model_rules: Default::default(),
        }
    }

    pub fn set_candidate_health(&self, candidate_id: &str, health: CandidateHealth) -> bool {
        let updated = self
            .lock_scheduler()
            .set_candidate_health(candidate_id, health);
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }

    pub fn remove_candidate(&self, candidate_id: &str) -> bool {
        self.invalidate_account_quota_reference_source(candidate_id);
        // Scheduler removal is graceful when a lease is active: keep the
        // executor alive until the request reaches its terminal outcome.
        let (removed, deferred) = {
            let mut scheduler = self.lock_scheduler();
            let removed = scheduler.remove(candidate_id).is_some();
            (removed, scheduler.candidate(candidate_id).is_some())
        };
        crate::poison::mutex(&self.provider_metadata.codex_manifests).remove(candidate_id);
        if !deferred {
            crate::poison::mutex(&self.account_state.passive_quotas).remove(candidate_id);
            if let Some(account) = self.account_state.executors.get(candidate_id) {
                account.active.store(false, Ordering::Release);
                *crate::poison::write(&account.agent_identity) = None;
            }
        }
        if let Some(store) = self.response_affinity_store.as_ref() {
            let _ = store.delete_candidate(candidate_id);
        }
        if removed {
            self.candidate_availability.notify_waiters();
        }
        removed
    }

    /// Refresh cadence follows physical members, not protocol-route aliases.
    /// A zero lookback returns only live reservations, including pending sends.
    pub fn active_member_keys(&self, now_ms: u64, recent_ms: u64) -> BTreeSet<String> {
        self.lock_scheduler().active_member_keys(now_ms, recent_ms)
    }

    pub fn account_last_used_at_ms(&self, account_id: &str) -> Option<u64> {
        self.lock_scheduler()
            .candidates()
            .filter(|row| {
                row.kind == CandidateKind::OAuthAccount
                    && row.account_id.as_deref().unwrap_or(&row.id) == account_id
            })
            .filter_map(|row| row.last_used_at)
            .max()
    }

    pub fn candidate_runtime_order(&self) -> Vec<crate::CandidateRuntimeSnapshot> {
        RuntimeOrderProjection::capture(self).into_order(
            &CandidateScope::default(),
            &crate::ModelRules::default(),
            &crate::WireApi::ALL_NATIVE,
            runtime_now_ms(),
        )
    }

    /// Unranked operational state. Use `candidate_runtime_order` for card order.
    pub fn candidate_runtime_statuses(&self) -> Vec<crate::CandidateRuntimeSnapshot> {
        RuntimeOrderProjection::capture(self).into_statuses(runtime_now_ms())
    }

    /// Read-only reserve policy: positive ordinary quota on a compatible pool
    /// member, independent of saved reset credits and paid-credit fallback.
    pub fn ordinary_quota_alternative_available(
        &self,
        account_id: &str,
        now_ms: u64,
    ) -> Option<bool> {
        let projection = self.lock_scheduler().clone();
        let target = projection.candidates().find(|candidate| {
            candidate.id == account_id
                && candidate.kind == CandidateKind::OAuthAccount
                && candidate.enabled
                && !candidate.draining
                && candidate.secret_available
                && candidate.health.is_eligible()
        })?;
        let models = crate::ModelRules {
            allowed: target
                .models
                .iter()
                .filter(|model| {
                    target.model_rules.allows(model) && !super::super::is_image_model_id(model)
                })
                .cloned()
                .collect(),
            ..Default::default()
        };
        if models.allowed.is_empty() {
            return None;
        }
        let protocol = target.protocol;
        let confirmed_credit_fallbacks = {
            let quotas = crate::poison::mutex(&self.account_state.passive_quotas);
            quotas
                .iter()
                .filter(|(_, state)| {
                    state.snapshot.standard_windows().any(|window| {
                        window.is_exhausted()
                            && crate::quota::observation_is_fresh(
                                Some(window.observed_at_ms),
                                now_ms,
                                crate::scheduler::QUOTA_STALE_AFTER_MS,
                            )
                    })
                })
                .map(|(id, _)| id.clone())
                .collect::<BTreeSet<_>>()
        };
        let statuses = projection.into_runtime_statuses(
            &CandidateScope::default(),
            |model| models.allows(model),
            &[protocol],
            now_ms,
        );
        let mut unknown = false;
        for candidate in statuses {
            if candidate.kind != CandidateKind::OAuthAccount
                || candidate.candidate_id == account_id
                || !(candidate.available || candidate.capacity_wait)
            {
                continue;
            }
            let Some(headroom) = candidate.resource_headroom else {
                unknown = true;
                continue;
            };
            if headroom
                .quota_remaining_basis_points
                .is_some_and(|remaining| remaining > 0)
            {
                return Some(true);
            }
            if headroom.quota_remaining_basis_points.is_none()
                && !confirmed_credit_fallbacks.contains(&candidate.candidate_id)
            {
                unknown = true;
            }
        }
        (!unknown).then_some(false)
    }

    pub fn candidate_runtime_order_for_key(
        &self,
        key_id: &str,
    ) -> Vec<crate::CandidateRuntimeSnapshot> {
        let Some(key) = self.enabled_key(key_id) else {
            let mut order = self.candidate_runtime_order();
            for candidate in &mut order {
                candidate.next_for_new_request = false;
            }
            return order;
        };
        let scope = key.access.scope_snapshot();
        RuntimeOrderProjection::capture(self).into_order(
            &scope,
            &key.access.model_rules,
            key.access.client_protocols(),
            runtime_now_ms(),
        )
    }

    pub fn account_candidate_is_active(&self, candidate_id: &str) -> bool {
        self.account_state
            .executors
            .get(candidate_id)
            .is_some_and(|account| account.active.load(Ordering::Acquire))
    }

    pub fn clear_candidate_cooldown(&self, candidate_id: &str, model: &str) -> bool {
        let updated = self.lock_scheduler().clear_cooldown(candidate_id, model);
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }

    pub fn set_candidate_cooldown(
        &self,
        candidate_id: &str,
        model: &str,
        retry_at_ms: u64,
    ) -> bool {
        let updated = self
            .lock_scheduler()
            .set_cooldown(candidate_id, model, retry_at_ms);
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{GatewayRuntimeOptions, RuntimeLocalKey, RuntimeSource};
    use crate::{LocalGatewayKey, ModelRules, ProviderSource, WireApi};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn delayed_preview_never_acknowledges_newer_admission_or_release() {
        let runtime = GatewayRuntime::from_pool(
            vec![RuntimeSource::unrestricted(ProviderSource {
                id: "synthetic::source".into(),
                name: "Synthetic source".into(),
                base_url: "https://example.test/v1".into(),
                api_key: "synthetic-upstream".into(),
                proxy_url: None,
                wire_api: WireApi::Responses,
                models: vec!["gpt-test".into()],
            })],
            vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
                id: "synthetic-key".into(),
                secret: "synthetic-local".into(),
            })],
            GatewayRuntimeOptions::default(),
            Arc::new(|_| {}),
        )
        .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured_events = events.clone();
        runtime.set_activity_callback(move |event| captured_events.lock().unwrap().push(event));
        let key = runtime.authenticated_key(&runtime.keys[0]);
        let now = runtime_now_ms();
        let idle = RuntimeOrderProjection::capture(&runtime);
        let (_, lease) = runtime
            .select_and_reserve(
                &key,
                "gpt-test",
                &[WireApi::Responses],
                &HashSet::new(),
                (None, None),
                now,
            )
            .await
            .unwrap();
        let active = RuntimeOrderProjection::capture(&runtime);
        drop(lease);

        let idle = idle.into_order(
            &CandidateScope::default(),
            &ModelRules::default(),
            &WireApi::ALL_NATIVE,
            now,
        );
        let active = active.into_order(
            &CandidateScope::default(),
            &ModelRules::default(),
            &WireApi::ALL_NATIVE,
            now,
        );
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(idle[0].member_key, "source:synthetic::source");
        assert_eq!(active[0].member_key, events[0].member_key);
        assert_eq!(events[1].member_key, events[0].member_key);
        assert_eq!(
            serde_json::to_value(&events[0]).unwrap()["memberKey"],
            idle[0].member_key
        );
        assert_eq!(events[0].active_request_count, 1);
        assert_eq!(events[1].active_request_count, 0);
        assert_eq!(idle[0].active_request_count, 0);
        assert!(idle[0].activity_revision < events[0].revision);
        assert_eq!(active[0].active_request_count, 1);
        assert_eq!(active[0].activity_revision, events[0].revision);
        assert!(active[0].activity_revision < events[1].revision);
        for order in [
            runtime.candidate_runtime_order(),
            runtime.candidate_runtime_order_for_key("synthetic-key"),
            runtime.candidate_runtime_statuses(),
        ] {
            assert_eq!(order[0].runtime_id, events[1].runtime_id);
            assert_eq!(order[0].activity_revision, events[1].revision);
            assert_eq!(order[0].active_request_count, 0);
        }
    }
}
