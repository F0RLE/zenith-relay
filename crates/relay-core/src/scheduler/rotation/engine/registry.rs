//! Validated members, observations and physical capacity limits.

use super::*;

impl RotationCandidate {
    fn configured_limit(&self) -> Option<u32> {
        [self.capacity_limit, self.max_concurrency]
            .into_iter()
            .filter(|limit| *limit > 0)
            .min()
    }
}

impl RotationEngine {
    pub(crate) fn next_request_id() -> RequestId {
        RequestId(NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn mode(&self) -> RotationMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: RotationMode) {
        if self.mode != mode {
            self.rotation_credit.clear();
            for cursor in self.round_robin_cursor.values_mut() {
                cursor.pending.clear();
            }
            self.mode = mode;
        }
    }

    pub fn set_quota_stale_after_ms(&mut self, stale_after_ms: u64) {
        self.quota_stale_after_ms = stale_after_ms.max(1);
    }

    pub fn set_max_in_flight(&mut self, max_in_flight: u32) -> Result<(), &'static str> {
        if max_in_flight == 0 || max_in_flight > 65_536 {
            return Err("rotation runtime capacity is invalid");
        }
        // Shrinking a limit stops new admissions, never releases active work.
        self.max_in_flight = max_in_flight;
        Ok(())
    }

    pub fn active_leases(&self) -> usize {
        self.leases.len()
    }

    /// A conservative admission fast path: no route can be selected while
    /// every physical capacity is occupied. Disabled or otherwise blocked
    /// candidates with free capacity deliberately return false here; their
    /// exact per-request eligibility still belongs to normal selection.
    pub(crate) fn all_capacity_reserved(&self, now_ms: u64) -> bool {
        self.runtime_capacity_full()
            || self.candidates.values().all(|runtime| {
                let load = self.member_load(&runtime.candidate);
                load.in_flight >= load.slots(now_ms) || runtime.route_capacity_full()
            })
    }

    pub(in crate::scheduler) fn runtime_capacity_full(&self) -> bool {
        self.leases.len() >= self.max_in_flight as usize
    }

    pub(super) fn manual_capacity(&self, capacity_key: &str) -> Option<u32> {
        self.physical
            .get(capacity_key)
            .map(|group| group.limit)
            .filter(|limit| *limit > 0)
            .map(|limit| limit.min(self.max_in_flight))
    }

    pub(super) fn member_limit(&self, member: &RotationCandidate) -> Option<u32> {
        if self.physical.len() == self.candidates.len() {
            // All registered groups are singletons. Occupied slots still
            // come from the physical ledger, which may hold an older lease.
            member.configured_limit().map(|n| n.min(self.max_in_flight))
        } else {
            self.manual_capacity(&member.capacity_key)
        }
    }

    pub(super) fn near_reserve(&self, key: &str, now: u64) -> bool {
        self.guarded_observation(key, now).is_some()
    }

    pub(super) fn model_guard(&self, key: &str, model: &str, now: u64) -> Option<u64> {
        self.shared_model_guard(key, model, None, now)
    }

    pub(super) fn shared_model_guard(
        &self,
        key: &str,
        model: &str,
        sibling: Option<&str>,
        now: u64,
    ) -> Option<u64> {
        self.physical
            .get(key)?
            .ids
            .iter()
            .map(|id| &self.candidates[id].candidate)
            .filter(|member| member.enabled && !member.draining)
            .filter_map(|member| {
                member.provider_budget.shared_guard(
                    Some(model),
                    sibling,
                    now,
                    self.quota_stale_after_ms,
                )
            })
            .min()
    }

    pub(super) fn model_guard_busy(
        &self,
        key: &str,
        model: &str,
        now: u64,
        own: Option<LeaseId>,
    ) -> bool {
        self.model_guard(key, model, now).is_some()
            && self.leases.values().any(|lease| {
                Some(lease.lease_id) != own
                    && lease.capacity_key == key
                    && self
                        .shared_model_guard(key, model, Some(&lease.route.model), now)
                        .is_some()
            })
    }

    pub(super) fn guarded_observation(&self, key: &str, now: u64) -> Option<u64> {
        self.physical
            .get(key)?
            .ids
            .iter()
            .map(|id| &self.candidates[id].candidate)
            .filter(|member| member.enabled && !member.draining)
            .filter_map(|member| member.guarded_observation(now, self.quota_stale_after_ms))
            .min()
    }

    pub fn upsert(&mut self, candidate: RotationCandidate) -> Result<(), &'static str> {
        self.upsert_with_counter(candidate, None)
    }

    pub(crate) fn upsert_with_counter(
        &mut self,
        mut candidate: RotationCandidate,
        origin: Option<crate::quota::QuotaOrigin>,
    ) -> Result<(), &'static str> {
        candidate.validate()?;
        let capacity_key = candidate.capacity_key.clone();
        let candidate_id = candidate.id.clone();
        if let Some(runtime) = self
            .candidates
            .get_mut(&candidate_id)
            .filter(|runtime| runtime.candidate.capacity_key == capacity_key)
        {
            let routes_changed = runtime.candidate.routes != candidate.routes;
            let capacity_changed = runtime.candidate.capacity_limit != candidate.capacity_limit
                || runtime.candidate.requests_per_minute != candidate.requests_per_minute
                || runtime.candidate.max_concurrency != candidate.max_concurrency;
            // Config edits are not provider observations. A weight/order edit
            // cannot clear auth, quota, rate or active leases.
            candidate.auth = runtime.candidate.auth;
            candidate.quota = runtime.candidate.quota;
            candidate.quota_remaining_basis_points = runtime.candidate.quota_remaining_basis_points;
            candidate.quota_observed_at_ms = runtime.candidate.quota_observed_at_ms;
            let previous = &runtime.candidate.provider_budget.quota;
            if candidate.provider_budget.quota.observed_at_ms <= previous.observed_at_ms {
                candidate.provider_budget.quota.clone_from(previous);
            } else if !candidate.provider_budget.quota.retain_blocks(
                previous,
                origin,
                self.quota_stale_after_ms,
            ) {
                return Err("too many provider quota windows");
            }
            candidate.provider_credits_micro_units = runtime.candidate.provider_credits_micro_units;
            candidate.provider_credits_unlimited = runtime.candidate.provider_credits_unlimited;
            candidate.provider_credits_observed_at_ms =
                runtime.candidate.provider_credits_observed_at_ms;
            candidate.rate = runtime.candidate.rate;
            candidate.route_rates = runtime
                .candidate
                .route_rates
                .iter()
                .filter(|(route_key, _)| {
                    candidate.routes.contains_key(*route_key)
                        && candidate.routes.get(*route_key)
                            == runtime.candidate.routes.get(*route_key)
                })
                .map(|(route_key, rate)| (route_key.clone(), *rate))
                .collect();
            for route_key in candidate.routes.keys() {
                candidate
                    .route_rates
                    .entry(route_key.clone())
                    .or_insert(RateState::Ready);
            }
            let shares_changed = candidate.weight != runtime.candidate.weight;
            let leaving = runtime.candidate.enabled
                && !runtime.candidate.draining
                && (!candidate.enabled || candidate.draining);
            if shares_changed || routes_changed {
                self.rotation_credit.retain(|route_key, _| {
                    if shares_changed {
                        !candidate.routes.contains_key(route_key)
                            && !runtime.candidate.routes.contains_key(route_key)
                    } else {
                        candidate.routes.get(route_key) == runtime.candidate.routes.get(route_key)
                    }
                });
            }
            if routes_changed {
                self.circuits.retain_routes(&candidate_id, |key| {
                    candidate.routes.get(key) == runtime.candidate.routes.get(key)
                });
                self.health.retain_routes(&candidate_id, |key| {
                    candidate.routes.contains_key(key)
                        && candidate.routes.get(key) == runtime.candidate.routes.get(key)
                });
            }
            runtime.pace.observe(&runtime.candidate, &candidate);
            runtime.candidate = candidate;
            if leaving && !shares_changed {
                self.prune_inactive_shares(&capacity_key);
            }
            if routes_changed {
                self.prune_round_robin_cursors(&capacity_key);
            }
            if capacity_changed {
                self.recompute_capacity_limit(&capacity_key);
            }
        } else {
            let generation = self
                .next_candidate_generation
                .checked_add(1)
                .ok_or("rotation identity generation exhausted")?;
            // A route ID reassigned to another physical member starts a new
            // generation. Outstanding leases retain their original capacity key.
            self.remove(&candidate_id);
            self.next_candidate_generation = generation;
            self.candidate_generations
                .insert(candidate_id.clone(), generation);
            self.physical
                .entry(capacity_key.clone())
                .or_default()
                .ids
                .insert(candidate_id.clone());
            self.candidates.insert(
                candidate_id,
                CandidateRuntime {
                    keys: Arc::new(CandidateKeys {
                        id: candidate.id.clone(),
                        capacity_key: capacity_key.clone(),
                    }),
                    candidate,
                    in_flight: 0,
                    pace: Default::default(),
                },
            );
            self.recompute_capacity_limit(&capacity_key);
        }
        Ok(())
    }

    pub fn recovery_policy(&self) -> RecoveryPolicy {
        self.recovery_policy
    }

    pub fn set_recovery_policy(&mut self, mut policy: RecoveryPolicy) {
        policy.successful_requests_per_credit = policy.successful_requests_per_credit.max(1);
        policy.max_in_flight = policy.max_in_flight.max(1);
        self.recovery_policy = policy;
        self.recovery_credits = self.recovery_credits.min(policy.initial_credits);
    }

    pub fn recovery_credits(&self) -> u32 {
        self.recovery_credits
    }

    pub fn recovery_in_flight(&self) -> u32 {
        self.recovery_in_flight
    }

    pub fn candidate(&self, candidate_id: &str) -> Option<&RotationCandidate> {
        self.candidates
            .get(candidate_id)
            .map(|runtime| &runtime.candidate)
    }

    /// A physical limit edit also applies to aliases absent from this quote.
    /// Keep per-route caps and outstanding leases intact.
    pub fn sync_physical_limit(&mut self, key: &str, slots: u32) {
        let Some(group) = self.physical.get(key) else {
            return;
        };
        for id in &group.ids {
            let runtime = self
                .candidates
                .get_mut(id)
                .expect("registered physical alias");
            runtime.candidate.capacity_limit = slots;
        }
        self.recompute_capacity_limit(key);
    }

    /// Update pacing evidence without rebuilding the route registry. A linked
    /// reading never becomes a direct measurement or a dispatch grant.
    pub fn sync_account_windows(
        &mut self,
        id: &str,
        limits: crate::quota::AccountQuotaLimits,
        windows: crate::quota::AccountQuotaEvidence,
        reader: Option<crate::CandidateQuotaReference>,
        deadline: Option<crate::quota::QuotaSpendDeadline>,
    ) {
        let mut readers = Vec::new();
        let direct = if let Some(reference) = &reader {
            readers.push(crate::quota::LinkedAccountQuotaEvidence {
                source_account_id: reference.source_account_id.clone(),
                windows: reference
                    .valid_until_ms
                    .map_or(windows, |end| windows.with_source_expiry(end)),
                authoritative: reference.block_when_exhausted,
            });
            Default::default()
        } else {
            windows
        };
        self.sync_account_evidence(id, limits, direct, reader, readers, deadline);
    }

    /// A reader can still confirm an individual capped window after its
    /// combined ranking observation expired. Never merge unrelated readers.
    pub fn sync_account_evidence(
        &mut self,
        id: &str,
        limits: crate::quota::AccountQuotaLimits,
        direct: crate::quota::AccountQuotaEvidence,
        reader: Option<crate::CandidateQuotaReference>,
        readers: Vec<crate::quota::LinkedAccountQuotaEvidence>,
        deadline: Option<crate::quota::QuotaSpendDeadline>,
    ) {
        let Some(group) = self
            .candidates
            .get(id)
            .and_then(|r| self.physical.get(&r.candidate.capacity_key))
        else {
            return;
        };
        let source = reader
            .as_ref()
            .map(|r| r.source_account_id.as_str())
            .filter(|_| !direct.has_reported_base_quota());
        let windows = source.map_or(direct, |id| {
            readers
                .iter()
                .find(|r| r.source_account_id == id)
                .map(|r| r.windows)
                .unwrap_or_default()
        });
        // The cap applies to the physical account. An idle model alias must
        // not keep an old reading alive after a refresh on another model.
        for alias in &group.ids {
            let runtime = self.candidates.get_mut(alias).expect("registered alias");
            let member = &mut runtime.candidate;
            runtime
                .pace
                .observe_windows(member, limits, source, windows);
            member.spend_deadline = deadline;
            member.quota_limits = limits;
            member.linked_quota_limit_readers.clone_from(&readers);
            member.quota_limit_evidence = direct;
            member.quota_reference.clone_from(&reader);
        }
    }

    fn prune_inactive_shares(&mut self, capacity_key: &str) {
        let group = &self.physical[capacity_key];
        self.rotation_credit.retain(|route, credits| {
            if !group.ids.iter().any(|id| {
                let member = &self.candidates[id].candidate;
                member.enabled && !member.draining && member.routes.contains_key(route)
            }) {
                credits.remove(capacity_key);
            }
            !credits.is_empty()
        });
    }

    /// Applies owner-local observations to the rotation registry without touching
    /// leases, circuit generations or response ownership.
    pub fn sync_candidate_state(
        &mut self,
        candidate_id: &str,
        enabled: bool,
        draining: bool,
        auth: AuthState,
        quota: QuotaState,
        rate: RateState,
    ) -> bool {
        let Some(runtime) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        let leaving =
            runtime.candidate.enabled && !runtime.candidate.draining && (!enabled || draining);
        runtime.candidate.enabled = enabled;
        runtime.candidate.draining = draining;
        runtime.candidate.auth = auth;
        runtime.candidate.quota = quota;
        runtime.candidate.rate = rate;
        if leaving {
            let capacity = runtime.candidate.capacity_key.clone();
            self.prune_inactive_shares(&capacity);
        }
        true
    }

    /// Applies a cooldown observation to one exact model/operation route.
    /// Global rate state remains separate and is used only when a route has no
    /// more specific observation.
    pub fn sync_candidate_route_rate(
        &mut self,
        candidate_id: &str,
        route_key: &str,
        rate: RateState,
    ) -> bool {
        let Some(runtime) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        runtime
            .candidate
            .route_rates
            .insert(route_key.to_owned(), rate);
        true
    }

    /// Removes a candidate from future admission while leaving existing lease
    /// identities valid until their owner settles.  The lease stores its
    /// physical capacity key, so a remove-and-readd cannot release the new
    /// candidate's reservation by accident.
    pub fn remove(&mut self, candidate_id: &str) -> Option<RotationCandidate> {
        let runtime = self.candidates.remove(candidate_id)?;
        self.candidate_generations.remove(candidate_id);
        self.quota_revisions.remove(candidate_id);
        self.circuits.retain_routes(candidate_id, |_| false);
        self.health.retain_routes(candidate_id, |_| false);
        let capacity_key = runtime.candidate.capacity_key.clone();
        if let Some(group) = self.physical.get_mut(&capacity_key) {
            group.ids.remove(candidate_id);
        }
        self.recompute_capacity_limit(&capacity_key);
        self.rotation_credit
            .retain(|route_key, _| !runtime.candidate.routes.contains_key(route_key));
        self.prune_round_robin_cursors(&capacity_key);
        Some(runtime.candidate)
    }

    fn prune_round_robin_cursors(&mut self, changed_capacity: &str) {
        let candidates = &self.candidates;
        self.round_robin_cursor.retain(|route, cursor| {
            let mut members = candidates
                .values()
                .filter(|runtime| runtime.candidate.routes.contains_key(route))
                .peekable();
            if members.peek().is_none() {
                return false;
            }
            if !members.any(|runtime| runtime.candidate.capacity_key == changed_capacity) {
                cursor.last_turn.remove(changed_capacity);
                cursor.pending.retain(|_, (key, _)| key != changed_capacity);
            }
            true
        });
    }

    fn recompute_capacity_limit(&mut self, capacity_key: &str) {
        let Some(group) = self.physical.get_mut(capacity_key) else {
            return;
        };
        if group.ids.is_empty() {
            self.physical.remove(capacity_key);
            if let Some(active) = self.workload.remove(capacity_key)
                && active.units > 0
            {
                let work = self.workload.entry(capacity_key.to_owned()).or_default();
                work.units = active.units;
                work.predicted = active.predicted;
            }
            return;
        }
        group.limit = group
            .ids
            .iter()
            .filter_map(|id| self.candidates[id].candidate.configured_limit())
            .min()
            .unwrap_or_default();
        group.rpm = group
            .ids
            .iter()
            .map(|id| self.candidates[id].candidate.requests_per_minute)
            .filter(|n| *n != 0)
            .min()
            .unwrap_or_default();
    }

    pub fn in_flight(&self, candidate_id: &str) -> u32 {
        self.candidates
            .get(candidate_id)
            .map_or(0, |runtime| runtime.in_flight)
    }

    pub fn capacity_in_flight(&self, capacity_key: &str) -> u32 {
        self.capacity_in_flight
            .get(capacity_key)
            .copied()
            .unwrap_or_default()
    }

    pub fn set_auth(&mut self, candidate_id: &str, auth: AuthState) -> bool {
        self.candidates
            .get_mut(candidate_id)
            .map(|runtime| runtime.candidate.auth = auth)
            .is_some()
    }

    pub fn set_quota(&mut self, candidate_id: &str, quota: QuotaState) -> bool {
        let revision = self
            .quota_revisions
            .get(candidate_id)
            .copied()
            .unwrap_or_default()
            .saturating_add(1);
        self.set_quota_if_newer(candidate_id, quota, revision)
    }

    /// Applies a provider observation only when its fence is newer than the
    /// observation already installed for this candidate.  In particular, a
    /// positive cached read that races a newer 429 cannot reopen a route.
    pub fn set_quota_if_newer(
        &mut self,
        candidate_id: &str,
        quota: QuotaState,
        revision: u64,
    ) -> bool {
        let stored_revision = self
            .quota_revisions
            .get(candidate_id)
            .copied()
            .unwrap_or_default();
        if revision <= stored_revision {
            return false;
        }
        let Some(runtime) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        runtime.candidate.quota = quota;
        if !matches!(quota, QuotaState::Available) {
            runtime.candidate.quota_remaining_basis_points = None;
            runtime.candidate.quota_observed_at_ms = None;
        }
        self.quota_revisions
            .insert(candidate_id.to_owned(), revision);
        true
    }

    pub fn set_quota_remaining(
        &mut self,
        candidate_id: &str,
        remaining_basis_points: Option<u64>,
        observed_at_ms: Option<u64>,
    ) -> bool {
        let Some(runtime) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        runtime.candidate.quota_remaining_basis_points = remaining_basis_points;
        runtime.candidate.quota_observed_at_ms =
            observed_at_ms.filter(|_| remaining_basis_points.is_some());
        true
    }

    /// Revoke the existing observation without inventing a newer sample.
    /// Ordinary upserts deliberately preserve evidence at equal timestamps.
    pub(crate) fn invalidate_provider_quota(&mut self, id: &str, read_started_ms: u64) {
        if let Some(runtime) = self.candidates.get_mut(id) {
            let quota = &mut runtime.candidate.provider_budget.quota;
            if quota.observed_at_ms <= read_started_ms {
                quota.keep_blocks_only();
            }
        }
    }

    pub fn set_provider_credits(
        &mut self,
        candidate_id: &str,
        credits_micro_units: Option<u64>,
        unlimited: bool,
        observed_at_ms: Option<u64>,
    ) -> bool {
        let Some(runtime) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        runtime.candidate.provider_credits_micro_units = credits_micro_units;
        runtime.candidate.provider_credits_unlimited = unlimited;
        runtime.candidate.provider_credits_observed_at_ms = observed_at_ms;
        true
    }

    pub fn set_rate(&mut self, candidate_id: &str, rate: RateState) -> bool {
        self.candidates
            .get_mut(candidate_id)
            .map(|runtime| runtime.candidate.rate = rate)
            .is_some()
    }

    pub fn set_enabled(&mut self, candidate_id: &str, enabled: bool) -> bool {
        let Some(candidate) = self.candidate(candidate_id) else {
            return false;
        };
        self.sync_candidate_state(
            candidate_id,
            enabled,
            candidate.draining,
            candidate.auth,
            candidate.quota,
            candidate.rate,
        )
    }
}
