//! Atomic reservations, final dispatch fences and idempotent settlement.

use super::admission::RankedCandidates;
use super::*;

impl RotationEngine {
    /// Releases an admission that never reached a wire dispatch. This is used
    /// when a second, owner-local validation loses a race after rotation reserved a
    /// candidate. It does not create a health observation or spend recovery.
    pub fn release_unstarted(&mut self, lease_id: LeaseId) -> bool {
        self.take_reservation(lease_id, false).is_some()
    }

    fn take_reservation(&mut self, lease_id: LeaseId, claimed: bool) -> Option<LeaseRuntime> {
        let pending = self.leases.get(&lease_id)?;
        if pending.attempt_id.is_some() || (pending.external_claimed && !claimed) {
            return None;
        }
        let mut lease = self.leases.remove(&lease_id)?;
        if let Some(turn) = lease.turn.take() {
            self.finish_turn(&lease.route_key, lease_id, turn, claimed);
        }
        self.release_capacity(&lease);
        Some(lease)
    }

    fn current_member(&self, lease: &LeaseRuntime) -> bool {
        self.candidate_generations.get(&lease.candidate_id) == Some(&lease.candidate_generation)
            && self
                .candidates
                .get(&lease.candidate_id)
                .is_some_and(|runtime| {
                    runtime.candidate.capacity_key == lease.capacity_key
                        && runtime.candidate.routes.get(&lease.route_key) == Some(&lease.route)
                })
    }

    /// PostgreSQL confirmed the physical permit. Keep the slot and latency
    /// clock until terminal delivery, but release the speculative turn now.
    pub fn confirm_external_claim(&mut self, lease_id: LeaseId) {
        if let Some(lease) = self.leases.get(&lease_id) {
            self.confirm_external_claim_at(lease_id, lease.reserved_ms);
        }
    }

    /// Charge the local rate window once, at acknowledgement rather than
    /// reservation. Denied and abandoned claims must not consume a turn.
    pub fn confirm_external_claim_at(&mut self, lease_id: LeaseId, now_ms: u64) {
        let Some(pending) = self.leases.get(&lease_id) else {
            return;
        };
        if pending.attempt_id.is_some() || pending.recovery || pending.external_claimed {
            return;
        }
        if self.current_member(pending) {
            let id = pending.candidate_id.clone();
            self.record_rate_charge(&id, now_ms);
        }
        let Some(lease) = self.leases.get_mut(&lease_id) else {
            return;
        };
        lease.external_claimed = true;
        if let Some(turn) = lease.turn.take() {
            let route = lease.route_key.clone();
            self.finish_turn(&route, lease_id, turn, true);
        }
    }

    /// Consume one local reservation after a confirmed external claim. No
    /// local dispatch, recovery credit, circuit transition or retry is created.
    pub fn finish_external_reservation(
        &mut self,
        lease_id: LeaseId,
        outcome: ExternalOutcome,
        now_ms: u64,
    ) -> bool {
        self.finish_timed_external_reservation(lease_id, outcome, now_ms, None)
    }

    /// Only uninterrupted time between an acknowledged claim and successful
    /// completion is suitable for learning. Never count time in the SQL queue.
    pub fn finish_timed_external_reservation(
        &mut self,
        lease_id: LeaseId,
        outcome: ExternalOutcome,
        now_ms: u64,
        elapsed_ms: Option<u64>,
    ) -> bool {
        let Some(lease) = self.take_reservation(lease_id, true) else {
            return false;
        };
        if lease.recovery || !self.current_member(&lease) {
            return false;
        }
        if lease.external_claimed && matches!(outcome, ExternalOutcome::Completed { .. }) {
            self.guard_spent_sample(&lease, lease.reserved_ms, now_ms);
        }
        let health = match outcome {
            ExternalOutcome::Unscored => return true,
            ExternalOutcome::Completed { first_output_ms } => {
                self.observe_first_output_latency(
                    &lease.candidate_id,
                    &lease.route_key,
                    lease.reasoning,
                    first_output_ms,
                    now_ms,
                );
                if lease.external_claimed {
                    self.observe_duration(&lease, elapsed_ms, now_ms);
                }
                HealthObservation::Success
            }
            ExternalOutcome::TransientFailure => HealthObservation::CountableTransient {
                provider_not_before_ms: None,
            },
        };
        self.observe_health(&lease.candidate_id, &lease.route_key, health, now_ms);
        self.record_work_outcome(&lease, health, now_ms);
        true
    }

    // A second sequential dispatch on the same reading would undo the
    // protection against parallel spending. The normal reader refreshes it.
    fn guard_spent_sample(&mut self, lease: &LeaseRuntime, sent: u64, now: u64) {
        let key = &lease.capacity_key;
        if self
            .guarded_observation(key, now)
            .is_some_and(|observed| observed <= sent)
            && let Some(work) = self.workload.get_mut(key)
        {
            work.guarded_send_ms = work.guarded_send_ms.max(Some(sent));
        }
        if self
            .model_guard(key, &lease.route.model, now)
            .is_some_and(|observed| observed <= sent)
            && let Some(work) = self.workload.get_mut(key)
        {
            work.guarded_model_sends
                .retain(|_, at| now.saturating_sub(*at) <= self.quota_stale_after_ms);
            let last = work
                .guarded_model_sends
                .entry(lease.route.model.to_ascii_lowercase())
                .or_default();
            *last = (*last).max(sent);
        }
    }

    pub(super) fn release_capacity(&mut self, lease: &LeaseRuntime) {
        if let Some(work) = self.workload.get_mut(&lease.capacity_key) {
            work.units = work.units.saturating_sub(lease.work);
            work.predicted = work.predicted.saturating_sub(lease.predicted_extra);
            if work.units == 0 && !self.physical.contains_key(&lease.capacity_key) {
                self.workload.remove(&lease.capacity_key);
            }
        }
        if self.candidate_generations.get(&lease.candidate_id).copied()
            == Some(lease.candidate_generation)
            && let Some(runtime) = self.candidates.get_mut(&lease.candidate_id)
        {
            runtime.in_flight = runtime.in_flight.saturating_sub(1);
        }
        let remove_capacity =
            if let Some(count) = self.capacity_in_flight.get_mut(&lease.capacity_key) {
                *count = count.saturating_sub(1);
                *count == 0
            } else {
                false
            };
        if remove_capacity {
            self.capacity_in_flight.remove(&lease.capacity_key);
        }
        if lease.recovery {
            self.recovery_in_flight = self.recovery_in_flight.saturating_sub(1);
            if let Some(circuit) = self.circuits.get_mut(&lease.candidate_id, &lease.route_key)
                && circuit.half_open_lease == Some(lease.lease_id)
            {
                circuit.half_open_lease = None;
                circuit.state = CircuitState::Open;
            }
        }
    }

    pub fn reserve(
        &mut self,
        request: &RotationRequest,
        now_ms: u64,
    ) -> Result<RotationLease, AdmissionError> {
        // Exclusive access keeps this snapshot stable until the lease is inserted.
        let rank = self.rank_candidates(request, now_ms);
        self.reserve_ranked(request, rank)
    }

    /// Describe and reserve the same decision without exposing a stale rank.
    /// The observer sees the engine before capacity or the rotation cursor moves.
    pub(in crate::scheduler) fn reserve_observed<T>(
        &mut self,
        request: &RotationRequest,
        now_ms: u64,
        observe: impl FnOnce(&Self, &RotationSelection) -> Option<T>,
    ) -> Result<(RotationLease, RotationSelection, T), AdmissionError> {
        let rank = self.rank_candidates(request, now_ms);
        let selection = rank
            .selection()
            .ok_or(AdmissionError::NoEligibleCandidate)?;
        let observed = observe(self, &selection).ok_or(AdmissionError::InvalidCandidate)?;
        let lease = self.reserve_ranked(request, rank)?;
        Ok((lease, selection, observed))
    }

    pub(super) fn reserve_ranked(
        &mut self,
        request: &RotationRequest,
        rank: RankedCandidates,
    ) -> Result<RotationLease, AdmissionError> {
        let selected = rank.selected.ok_or(AdmissionError::NoEligibleCandidate)?;
        let next_lease_id = self
            .next_lease_id
            .checked_add(1)
            .ok_or(AdmissionError::InvalidCandidate)?;
        let lease_id = LeaseId(next_lease_id);
        let recovery = selected.recovery;
        let candidate_id = selected.keys.id.clone();
        let (circuit_epoch, circuit_incident) = self
            .circuits
            .get(&candidate_id, &request.route_key)
            .map_or((0, 0), |circuit| (circuit.epoch, circuit.incident));
        let candidate_generation = self
            .candidate_generations
            .get(&candidate_id)
            .copied()
            .unwrap_or_default();
        if recovery {
            let circuit = self.circuits.ensure(&candidate_id, &request.route_key);
            if circuit.half_open_lease.is_some() {
                return Err(AdmissionError::CandidateChanged);
            }
            circuit.state = CircuitState::HalfOpen;
            circuit.half_open_lease = Some(lease_id);
        }
        let work = request.work_units(&candidate_id);
        let predicted_extra = self.predicted_work(request, &candidate_id, rank.now_ms) - work;
        let Some(runtime) = self.candidates.get_mut(&candidate_id) else {
            return Err(AdmissionError::InvalidCandidate);
        };
        self.next_lease_id = next_lease_id;
        runtime.in_flight = runtime.in_flight.saturating_add(1);
        let capacity_key = runtime.candidate.capacity_key.clone();
        let parallelism = *self
            .capacity_in_flight
            .entry(capacity_key.clone())
            .and_modify(|count| *count = count.saturating_add(1))
            .or_insert(1);
        let active = self.workload.entry(capacity_key.clone()).or_default();
        active.units += work;
        active.predicted += predicted_extra;
        if recovery {
            // A due trial with no ordinary alternative is demand-driven and
            // does not consume the exploration credit.  With a healthy
            // alternative present it consumes exactly one pool permit when
            // the application request is actually dispatched (not on a
            // preview or reservation that loses a race).
            self.recovery_in_flight = self.recovery_in_flight.saturating_add(1);
        }
        let mut lease = LeaseRuntime {
            candidate_id: candidate_id.clone(),
            candidate_generation,
            lease_id,
            request_id: request.request_id,
            route_key: request.route_key.clone(),
            reasoning: request.reasoning,
            route: RotationRoute {
                model: request.model.clone(),
                operation: request.operation,
            },
            capacity_key,
            work,
            affinity_turn: !rank.advance && self.mode == RotationMode::Automatic,
            predicted_extra,
            sent_at_ms: None,
            parallelism,
            reserved_ms: rank.now_ms,
            recovery,
            recovery_credit_required: recovery && rank.ordinary_alternatives,
            turn: None,
            external_claimed: false,
            attempt_id: None,
            circuit_epoch,
            circuit_incident,
            quota: runtime.candidate.quota,
            rate: runtime.candidate.rate,
            route_rate: runtime
                .candidate
                .route_rates
                .get(&request.route_key)
                .copied(),
        };
        if rank.advance {
            lease.turn = self.reserve_turn(&request.route_key, rank.group, &candidate_id);
        }
        self.leases.insert(lease_id, lease);
        Ok(RotationLease {
            lease_id,
            candidate_id,
            request_id: request.request_id,
            route_key: request.route_key.clone(),
            recovery,
        })
    }

    pub fn begin_dispatch(
        &mut self,
        lease_id: LeaseId,
        budget: &mut RequestBudget,
    ) -> Result<AttemptId, DispatchStartError> {
        self.begin_dispatch_at(lease_id, budget, crate::unix_time_ms())
    }

    /// Start a reserved dispatch using the same clock as quota observations.
    pub fn begin_dispatch_at(
        &mut self,
        lease_id: LeaseId,
        budget: &mut RequestBudget,
        now_ms: u64,
    ) -> Result<AttemptId, DispatchStartError> {
        self.begin_dispatch_internal(
            lease_id,
            budget,
            now_ms,
            false,
            DispatchCharge::GenerationOnly,
        )
    }

    /// Only the transport controller can retain a lease for a proven repair
    /// or a completed read-only tool turn. Every new generation is charged
    /// after the same availability, scope, and authorization fences.
    pub(crate) fn begin_transport_dispatch(
        &mut self,
        lease_id: LeaseId,
        budget: &mut RequestBudget,
        now_ms: u64,
        charge: DispatchCharge,
    ) -> Result<AttemptId, DispatchStartError> {
        self.begin_dispatch_internal(lease_id, budget, now_ms, true, charge)
    }

    fn begin_dispatch_internal(
        &mut self,
        lease_id: LeaseId,
        budget: &mut RequestBudget,
        now_ms: u64,
        allow_retained_lease: bool,
        charge: DispatchCharge,
    ) -> Result<AttemptId, DispatchStartError> {
        let Some(pending) = self.leases.get(&lease_id) else {
            return Err(DispatchStartError::UnknownLease);
        };
        let candidate_id = pending.candidate_id.clone();
        if pending.request_id != budget.request_id() {
            return Err(DispatchStartError::BudgetRequestMismatch);
        }
        if pending.external_claimed {
            return Err(DispatchStartError::AlreadyStarted);
        }
        // A verified auth/endpoint repair can retain the lease, but it must
        // present a newly charged, monotonically increasing wire dispatch.
        if pending.attempt_id.is_some_and(|previous_dispatch| {
            !allow_retained_lease || previous_dispatch.0 > u64::from(budget.dispatches())
        }) {
            return Err(DispatchStartError::AlreadyStarted);
        }
        let still_current = self
            .candidates
            .get(&pending.candidate_id)
            .is_some_and(|runtime| {
                let candidate = &runtime.candidate;
                self.candidate_generations.get(&pending.candidate_id)
                    == Some(&pending.candidate_generation)
                    && candidate.quota == pending.quota
                    && candidate.rate == pending.rate
                    && candidate.route_rates.get(&pending.route_key).copied() == pending.route_rate
                    && candidate.capacity_key == pending.capacity_key
                    && (self.capacity_in_flight(&pending.capacity_key) <= 1
                        || (!self.near_reserve(&pending.capacity_key, now_ms)
                            && !self.model_guard_busy(
                                &pending.capacity_key,
                                &pending.route.model,
                                now_ms,
                                Some(lease_id),
                            )))
                    && candidate
                        .supports_route(
                            &pending.route_key,
                            &pending.route.model,
                            pending.route.operation,
                        )
                        .is_ok()
                    && matches!(
                        self.candidate_gate_wait(
                            candidate,
                            &pending.route.model,
                            pending.route_rate,
                            now_ms
                        ),
                        Ok(None)
                    )
                    && self.rpm_wait_until(candidate, now_ms).is_none()
            });
        if !still_current {
            return Err(DispatchStartError::CandidateChanged);
        }
        let circuit = self.circuits.get(&pending.candidate_id, &pending.route_key);
        if circuit.is_some_and(|state| {
            state.epoch != pending.circuit_epoch && state.state != CircuitState::Closed
        }) {
            return Err(DispatchStartError::CandidateChanged);
        }
        let recovery_credit_required = pending.recovery_credit_required;
        if recovery_credit_required && self.recovery_credits == 0 {
            return Err(DispatchStartError::RecoveryBudgetExhausted);
        }
        let (circuit_epoch, circuit_incident) =
            circuit.map_or((0, 0), |state| (state.epoch, state.incident));
        let Some(lease) = self.leases.get_mut(&lease_id) else {
            return Err(DispatchStartError::UnknownLease);
        };
        let attempt_id = budget
            .start_dispatch_with_charge(charge)
            .ok_or(DispatchStartError::BudgetExhausted)?;
        if recovery_credit_required {
            self.recovery_credits = self.recovery_credits.saturating_sub(1);
        }
        // A peer may have closed the reservation's incident before this wire
        // send. Bind the actual attempt, including a retained transport lease,
        // to the current incident only after every dispatch gate has passed.
        lease.circuit_epoch = circuit_epoch;
        lease.circuit_incident = circuit_incident;
        lease.recovery_credit_required = false;
        lease.attempt_id = Some(attempt_id);
        lease.sent_at_ms = Some(now_ms);
        if let Some(turn) = lease.turn.take() {
            let route = lease.route_key.clone();
            self.finish_turn(&route, lease_id, turn, true);
        }
        self.record_rate_charge(&candidate_id, now_ms);
        Ok(attempt_id)
    }

    pub fn settle(
        &mut self,
        lease_id: LeaseId,
        observation: AttemptObservation,
        budget: &RequestBudget,
        now_ms: u64,
    ) -> Result<RotationSettlement, SettlementError> {
        self.settle_with_latency(lease_id, observation, budget, now_ms, None, true)
    }

    pub(super) fn settle_with_latency(
        &mut self,
        lease_id: LeaseId,
        observation: AttemptObservation,
        budget: &RequestBudget,
        now_ms: u64,
        first_output_latency_ms: Option<u64>,
        observation_owner_current: bool,
    ) -> Result<RotationSettlement, SettlementError> {
        self.settle_with_context(
            lease_id,
            observation,
            budget,
            now_ms,
            SettlementContext {
                first_output_latency_ms,
                observation_owner_current,
                revision: None,
            },
        )
    }

    pub(crate) fn settle_with_context(
        &mut self,
        lease_id: LeaseId,
        observation: AttemptObservation,
        budget: &RequestBudget,
        now_ms: u64,
        context: SettlementContext<'_>,
    ) -> Result<RotationSettlement, SettlementError> {
        let SettlementContext {
            first_output_latency_ms,
            observation_owner_current,
            revision,
        } = context;
        let Some(pending) = self.leases.get(&lease_id) else {
            return Err(SettlementError::UnknownLease);
        };
        if budget.request_id() != pending.request_id {
            return Err(SettlementError::BudgetRequestMismatch);
        }
        if pending.external_claimed {
            return Err(SettlementError::NotDispatched);
        }
        if pending.attempt_id.is_none()
            && matches!(
                observation.health,
                HealthObservation::Success
                    | HealthObservation::CountableTransient { .. }
                    | HealthObservation::SiwcInternalClose
            )
        {
            return Err(SettlementError::NotDispatched);
        }
        let mut lease = self
            .leases
            .remove(&lease_id)
            .ok_or(SettlementError::UnknownLease)?;
        if let Some(turn) = lease.turn.take() {
            self.finish_turn(&lease.route_key, lease_id, turn, false);
        }
        let observation_current = observation_owner_current && self.current_member(&lease);
        if observation_current
            && observation.execution.certainty != ExecutionCertainty::NotSent
            && let Some(sent) = lease.sent_at_ms
        {
            self.guard_spent_sample(&lease, sent, now_ms);
        }
        self.release_capacity(&lease);
        let health = observation.health;
        let (circuit, health_counted) = if observation_current {
            self.update_circuit(&lease, health, now_ms, revision)
        } else {
            // Replaced candidates and authorization incarnations retain their
            // execution outcome while releasing only their own capacity lease.
            (self.circuit(&lease.candidate_id, &lease.route_key), false)
        };
        if health_counted
            && !lease.recovery
            && lease.attempt_id.is_some()
            && matches!(observation.health, HealthObservation::Success)
        {
            self.successful_requests_since_recovery =
                self.successful_requests_since_recovery.saturating_add(1);
            if self.successful_requests_since_recovery
                >= self.recovery_policy.successful_requests_per_credit
            {
                self.recovery_credits = self
                    .recovery_credits
                    .saturating_add(1)
                    .min(self.recovery_policy.initial_credits);
                self.successful_requests_since_recovery = 0;
            }
        }
        // Health origin and replay evidence are independent. The driver must
        // prove a countable upstream failure; that never authorizes a retry
        // of possibly accepted work.
        if health_counted {
            self.record_work_outcome(&lease, health, now_ms);
            self.observe_health(&lease.candidate_id, &lease.route_key, health, now_ms);
            if health == HealthObservation::Success {
                self.observe_first_output_latency(
                    &lease.candidate_id,
                    &lease.route_key,
                    lease.reasoning,
                    first_output_latency_ms,
                    now_ms,
                );
                let elapsed = lease.sent_at_ms.and_then(|sent| now_ms.checked_sub(sent));
                self.observe_duration(&lease, elapsed, now_ms);
            }
        }
        let retry = match health {
            HealthObservation::Success => RetryDecision::Stop(RetryStopReason::Succeeded),
            HealthObservation::Busy
            | HealthObservation::Cancelled
            | HealthObservation::ClientError
            | HealthObservation::LocalError
            | HealthObservation::MonitoringFailure => {
                RetryDecision::Stop(if observation.health == HealthObservation::Cancelled {
                    RetryStopReason::Cancelled
                } else {
                    RetryStopReason::TerminalHealthObservation
                })
            }
            HealthObservation::CountableTransient { .. }
            | HealthObservation::SiwcInternalClose
            | HealthObservation::Unknown => budget.retry_decision(observation.execution),
        };
        Ok(RotationSettlement {
            candidate_id: lease.candidate_id,
            attempt_id: lease.attempt_id,
            retry,
            circuit,
            observation_current,
        })
    }

    pub fn cancel(
        &mut self,
        lease_id: LeaseId,
        budget: &RequestBudget,
        now_ms: u64,
    ) -> Result<RotationSettlement, SettlementError> {
        self.settle(
            lease_id,
            AttemptObservation {
                execution: ExecutionObservation::unknown(),
                health: HealthObservation::Cancelled,
            },
            budget,
            now_ms,
        )
    }
}
