//! Validated members, observations and physical capacity limits.

use super::*;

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
    pub(crate) fn all_capacity_reserved(&self) -> bool {
        self.runtime_capacity_full()
            || self.candidates.values().all(|runtime| {
                self.physical_capacity_full(&runtime.candidate.capacity_key)
                    || runtime.route_capacity_full()
            })
    }

    pub(super) fn runtime_capacity_full(&self) -> bool {
        self.leases.len() >= self.max_in_flight as usize
    }

    pub(super) fn effective_capacity(&self, capacity_key: &str) -> u32 {
        self.capacity_limits
            .get(capacity_key)
            .copied()
            .filter(|limit| *limit > 0)
            .unwrap_or(self.max_in_flight)
            .min(self.max_in_flight)
    }

    pub(super) fn physical_capacity_full(&self, capacity_key: &str) -> bool {
        self.capacity_in_flight(capacity_key) >= self.effective_capacity(capacity_key)
    }

    pub fn upsert(&mut self, mut candidate: RotationCandidate) -> Result<(), &'static str> {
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
                || runtime.candidate.max_concurrency != candidate.max_concurrency;
            // Config edits are not provider observations. A weight/order edit
            // cannot clear auth, quota, rate or active leases.
            candidate.auth = runtime.candidate.auth;
            candidate.quota = runtime.candidate.quota;
            candidate.quota_remaining_basis_points = runtime.candidate.quota_remaining_basis_points;
            candidate.quota_observed_at_ms = runtime.candidate.quota_observed_at_ms;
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
                self.rotation_credit.retain(|(route_key, _), _| {
                    if shares_changed {
                        !candidate.routes.contains_key(route_key)
                            && !runtime.candidate.routes.contains_key(route_key)
                    } else {
                        candidate.routes.get(route_key) == runtime.candidate.routes.get(route_key)
                    }
                });
            }
            if routes_changed {
                self.circuits.retain(|(id, key), _| {
                    id != &candidate_id
                        || candidate.routes.get(key) == runtime.candidate.routes.get(key)
                });
                self.health.retain(|(id, key), _| {
                    id != &candidate_id
                        || (candidate.routes.contains_key(key)
                            && candidate.routes.get(key) == runtime.candidate.routes.get(key))
                });
            }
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
            self.candidates.insert(
                candidate_id,
                CandidateRuntime {
                    candidate,
                    in_flight: 0,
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

    fn prune_inactive_shares(&mut self, capacity_key: &str) {
        self.rotation_credit.retain(|(route, capacity), _| {
            capacity != capacity_key
                || self.candidates.values().any(|runtime| {
                    let member = &runtime.candidate;
                    member.capacity_key == capacity_key
                        && member.enabled
                        && !member.draining
                        && member.routes.contains_key(route)
                })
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
        self.circuits
            .retain(|(candidate, _), _| candidate != candidate_id);
        self.health
            .retain(|(candidate, _), _| candidate != candidate_id);
        let capacity_key = runtime.candidate.capacity_key.clone();
        self.recompute_capacity_limit(&capacity_key);
        self.rotation_credit
            .retain(|(route_key, _), _| !runtime.candidate.routes.contains_key(route_key));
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
            }
            true
        });
    }

    pub(super) fn recompute_capacity_limit(&mut self, capacity_key: &str) {
        let mut members = self
            .candidates
            .values()
            .filter(|candidate| candidate.candidate.capacity_key == capacity_key)
            .peekable();
        if members.peek().is_none() {
            self.capacity_limits.remove(capacity_key);
            return;
        }
        let limit = members
            .flat_map(|runtime| {
                [
                    runtime.candidate.capacity_limit,
                    runtime.candidate.max_concurrency,
                ]
            })
            .filter(|limit| *limit > 0)
            .min()
            .unwrap_or_default();
        self.capacity_limits.insert(capacity_key.to_owned(), limit);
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
        let remaining = remaining_basis_points.filter(|remaining| *remaining > 0);
        runtime.candidate.quota_remaining_basis_points = remaining;
        runtime.candidate.quota_observed_at_ms = observed_at_ms.filter(|_| remaining.is_some());
        true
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
