//! Hard eligibility is deliberately independent of ranking, price and session hints.

use super::*;
use CandidateAvailability::{Blocked, Busy, Ready, WaitUntil};
use CandidateBlockReason as Block;

struct Gate {
    wait: Option<(u64, Block)>,
    budget: crate::quota::ProviderReading,
}

/// Evidence from this wave only. Neither the grant nor a lease is cached.
pub(super) struct Admitted<'a> {
    runtime: &'a CandidateRuntime,
    load: workload::Load<'a>,
    budget: crate::quota::ProviderReading,
    recovery: bool,
    due_at_ms: Option<u64>,
}

impl Admitted<'_> {
    pub(super) fn availability(&self) -> CandidateAvailability {
        Ready {
            recovery: self.recovery,
        }
    }
}

impl RotationEngine {
    pub fn candidate_availability(
        &self,
        request: &RotationRequest,
        id: &str,
        now: u64,
    ) -> CandidateAvailability {
        self.scoped_admission(request, id, now)
            .map_or_else(|state| state, |entry| entry.availability())
    }

    pub(super) fn scoped_admission(
        &self,
        request: &RotationRequest,
        id: &str,
        now: u64,
    ) -> Result<Admitted<'_>, CandidateAvailability> {
        if request.tried.contains(id) {
            return Err(Blocked(Block::AlreadyTried));
        }
        if request
            .allowed_candidates
            .as_ref()
            .is_some_and(|ids| !ids.contains(id))
        {
            return Err(Blocked(Block::NotAllowed));
        }
        if request.owner.as_deref().is_some_and(|owner| owner != id) {
            return Err(Blocked(Block::OwnerMismatch));
        }
        let Some(runtime) = self.candidates.get(id) else {
            return Err(Blocked(Block::Disabled));
        };
        self.runtime_availability(request, runtime, now)
    }

    fn runtime_availability<'a>(
        &'a self,
        request: &RotationRequest,
        runtime: &'a CandidateRuntime,
        now: u64,
    ) -> Result<Admitted<'a>, CandidateAvailability> {
        let member = &runtime.candidate;
        member
            .supports_route(&request.route_key, &request.model, request.operation)
            .map_err(Blocked)?;
        let rate = member.route_rates.get(&request.route_key).copied();
        let load = self.member_load(member);
        let Gate { mut wait, budget } = self
            .check_gate(member, &request.model, rate, now, load.work)
            .map_err(Blocked)?;
        if let Some(at) = self.rpm_wait_until(member, now)
            && wait.is_none_or(|(current, _)| at > current)
        {
            wait = Some((at, Block::RateLimited));
        }
        let circuit = self.circuits.get(&member.id, &request.route_key);
        // A retry cannot become a quarantine probe just by waiting. A hard
        // owner still uses its own route, subject to the same deadline below.
        if request.owner.is_none()
            && (request.retry_wave || !request.tried.is_empty())
            && circuit.is_some_and(|c| c.internal_closes.quarantined())
        {
            return Err(Blocked(Block::CircuitOpen));
        }
        if let Some(until) = circuit.and_then(|s| s.not_before_ms)
            && until > now
            && wait.is_none_or(|(at, _)| until > at)
        {
            wait = Some((until, Block::CircuitOpen));
        }
        if let Some((at_ms, reason)) = wait {
            return Err(WaitUntil { at_ms, reason });
        }
        if self.runtime_capacity_full()
            || load.in_flight >= load.slots(now)
            || runtime.route_capacity_full()
            || ((load.in_flight > 0 || request.shared_load.contains_key(&member.capacity_key))
                && (self.near_reserve(&member.capacity_key, now)
                    || self.model_guard_busy(&member.capacity_key, &request.model, now, None)))
        {
            return Err(Busy(Block::CapacityBusy));
        }
        let recovery = circuit.is_some_and(|c| c.state != CircuitState::Closed);
        if recovery
            && (self.recovery_in_flight >= self.recovery_policy.max_in_flight
                || circuit.is_some_and(|c| {
                    c.half_open_lease.is_some() || c.state == CircuitState::HalfOpen
                }))
        {
            return Err(Busy(Block::RecoveryBusy));
        }
        Ok(Admitted {
            runtime,
            load,
            budget,
            recovery,
            due_at_ms: circuit.filter(|_| recovery).and_then(|c| c.not_before_ms),
        })
    }

    /// Dispatch repeats these checks on the current registration, not a cached plan.
    pub(in crate::scheduler::rotation::engine) fn candidate_gate_wait(
        &self,
        member: &RotationCandidate,
        model: &str,
        route_rate: Option<RateState>,
        now: u64,
    ) -> Result<Option<(u64, Block)>, Block> {
        self.check_gate(
            member,
            model,
            route_rate,
            now,
            self.workload.get(&member.capacity_key),
        )
        .map(|gate| gate.wait)
    }

    fn check_gate(
        &self,
        member: &RotationCandidate,
        model: &str,
        route_rate: Option<RateState>,
        now: u64,
        work: Option<&workload::PhysicalWork>,
    ) -> Result<Gate, Block> {
        if member.grant_expires_at_ms.is_some_and(|at| now >= at) {
            return Err(Block::AuthRequired);
        }
        match member.auth {
            AuthState::Ready => {}
            AuthState::NeedsRefresh => return Err(Block::AuthRequired),
            AuthState::Blocked => return Err(Block::AuthBlocked),
        }
        let budget = member
            .provider_budget
            .reading(model, now, self.quota_stale_after_ms);
        if budget.blocked {
            return Err(Block::QuotaExhausted);
        }
        if budget.reserve_blocked
            || member.quota_limit_blocks(now, self.quota_stale_after_ms)
            || work.is_some_and(|work| {
                work.guarded_model_sends.iter().any(|(other, sent)| {
                    now.saturating_sub(*sent) <= self.quota_stale_after_ms
                        && self
                            .shared_model_guard(&member.capacity_key, model, Some(other), now)
                            .is_some_and(|observed| observed <= *sent)
                }) || work.guarded_send_ms.is_some_and(|sent| {
                    self.guarded_observation(&member.capacity_key, now)
                        .is_some_and(|observed| observed <= sent)
                })
            })
        {
            return Err(Block::AccountQuotaLimit);
        }
        let mut wait = member
            .linked_quota_wait_until(now, self.quota_stale_after_ms)
            .map(|at| (at, Block::LinkedQuotaExhausted));
        match member.quota {
            QuotaState::Available if member.quota_remaining_basis_points == Some(0) => {
                return Err(Block::QuotaExhausted);
            }
            QuotaState::CreditFallback { .. } if self.member_credits(member, now).is_some() => {}
            QuotaState::Exhausted { reset_at_ms } | QuotaState::CreditFallback { reset_at_ms } => {
                let reset = reset_at_ms
                    .filter(|at| *at > now)
                    .ok_or(Block::QuotaExhausted)?;
                wait = Some((reset, Block::QuotaExhausted));
            }
            QuotaState::Unknown | QuotaState::Available | QuotaState::Stale => {}
        }
        if let Some(reset) = budget.wait_until
            && wait.is_none_or(|(at, _)| reset > at)
        {
            wait = Some((reset, Block::QuotaExhausted));
        }
        for rate in std::iter::once(member.rate).chain(route_rate) {
            if let RateState::Limited { not_before_ms } = rate
                && not_before_ms > now
                && wait.is_none_or(|(at, _)| not_before_ms > at)
            {
                wait = Some((not_before_ms, Block::RateLimited));
            }
        }
        Ok(Gate { wait, budget })
    }

    pub(in crate::scheduler) fn active_linked_quota_wait(
        &self,
        id: &str,
        now: u64,
    ) -> Option<&crate::CandidateQuotaReference> {
        let member = self.candidate(id)?;
        member.linked_quota_wait_until(now, self.quota_stale_after_ms)?;
        member.quota_reference.as_ref()
    }

    pub fn next_wakeup(&self, request: &RotationRequest, now: u64) -> Option<u64> {
        self.request_availability(request, now)
            .filter_map(|(_, state)| match state {
                WaitUntil { at_ms, .. } => Some(at_ms),
                _ => None,
            })
            .min()
    }

    pub(in crate::scheduler) fn request_availability<'a>(
        &'a self,
        request: &'a RotationRequest,
        now: u64,
    ) -> impl Iterator<Item = (&'a str, CandidateAvailability)> + 'a {
        let scoped = request
            .allowed_candidates
            .as_ref()
            .filter(|_| request.owner.is_none());
        let all = (request.owner.is_none() && scoped.is_none()).then_some(&self.candidates);
        request
            .owner
            .iter()
            .chain(scoped.into_iter().flatten())
            .chain(all.into_iter().flat_map(|pool| pool.keys()))
            .map(move |id| (id.as_str(), self.candidate_availability(request, id, now)))
    }

    pub(in crate::scheduler::rotation::engine) fn ready_candidates(
        &self,
        request: &RotationRequest,
        now: u64,
    ) -> Vec<ReadyCandidate> {
        self.admit_wave(request, now, None)
    }

    pub(super) fn admit_wave<'a>(
        &'a self,
        request: &RotationRequest,
        now: u64,
        prices: Option<&Prices>,
    ) -> Vec<ReadyCandidate> {
        if let Some(id) = request.owner.as_deref() {
            if prices.is_some_and(|p| !p.contains_key(id)) {
                return Vec::new();
            }
            return self
                .scoped_admission(request, id, now)
                .into_iter()
                .map(|entry| self.project_ready(entry, request, now))
                .collect();
        }
        if let Some(prices) = prices {
            let available = prices
                .keys()
                .filter_map(|id| self.scoped_admission(request, id, now).ok());
            return self.collect_ready_members(available, request, now, Some(prices));
        }
        // The allowlist itself is the iterator, so no second membership
        // search is needed. Only this ownerless path skips the owner gate.
        let admit = |runtime: &'a CandidateRuntime| {
            if request.tried.contains(&runtime.candidate.id) {
                return None;
            }
            self.runtime_availability(request, runtime, now).ok()
        };
        if let Some(ids) = &request.allowed_candidates {
            let available = ids
                .iter()
                .filter_map(|id| self.candidates.get(id))
                .filter_map(admit);
            self.collect_ready_members(available, request, now, None)
        } else {
            let available = self.candidates.values().filter_map(admit);
            self.collect_ready_members(available, request, now, None)
        }
    }

    pub(super) fn collect_ready_members<'a>(
        &self,
        available: impl Iterator<Item = Admitted<'a>>,
        request: &RotationRequest,
        now: u64,
        prices: Option<&Prices>,
    ) -> Vec<ReadyCandidate> {
        let project = |entry| self.project_ready(entry, request, now);
        if self.physical.len() == self.candidates.len() {
            // The common case needs neither a second list nor a second
            // walk over the (much larger) registered candidates.
            let bound = available
                .size_hint()
                .1
                .unwrap_or(0)
                .min(self.candidates.len());
            let mut ready = Vec::with_capacity(bound);
            ready.extend(available.map(project));
            return ready;
        }
        // Stable ordering preserves the native projection on equal prices.
        let costs = prices.filter(|_| self.mode == RotationMode::Automatic);
        let mut members: Vec<_> = available.collect();
        members.sort_by(|a, b| {
            let a = &a.runtime.candidate;
            let b = &b.runtime.candidate;
            a.capacity_key
                .cmp(&b.capacity_key)
                .then_with(|| costs.map_or(std::cmp::Ordering::Equal, |p| p[&a.id].cmp(&p[&b.id])))
        });
        members.dedup_by(|a, b| a.runtime.keys.capacity_key == b.runtime.keys.capacity_key);
        members.into_iter().map(project).collect()
    }

    fn project_ready(
        &self,
        entry: Admitted<'_>,
        request: &RotationRequest,
        now: u64,
    ) -> ReadyCandidate {
        let member = &entry.runtime.candidate;
        let health = self.health.get(&member.id, &request.route_key);
        let remaining = self.combined_quota(member, entry.budget, now).0;
        ReadyCandidate {
            due_at_ms: entry.due_at_ms,
            keys: entry.runtime.keys.clone(),
            active_work: entry
                .load
                .active_work(request, &member.capacity_key, self.mode),
            affinity_work: entry.load.affinity_work(request, &member.capacity_key, now),
            effective_capacity: entry.load.target(now),
            priority: member.priority,
            weight: if self.mode == RotationMode::RoundRobin {
                1
            } else {
                member.weight
            },
            resources: self.route_resources(entry.runtime, remaining, now),
            recovery: entry.recovery,
            failure_score_milli: health.map_or(0, |h| self.decayed_failure_score(h, now)),
            first_output_latency_ms: health
                .and_then(|h| h.latency.get(&request.reasoning))
                .filter(|l| {
                    l.latency_window.has_sufficient_measurements(now)
                        && crate::quota::observation_is_fresh(
                            l.latency_observed_at_ms,
                            now,
                            HEALTH_HALF_LIFE_MS,
                        )
                })
                .and_then(|l| l.first_output_latency_ms),
        }
    }
}
