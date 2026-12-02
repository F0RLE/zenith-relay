use super::super::*;
use super::{
    CandidateLease, DispatchedAttempt, ExecutionCertainty, RequestBudget, RotationAttemptId,
    RotationAttemptObservation, RotationDispatchStartError, RotationExecutionObservation,
    RotationHealthObservation, RotationSettlement, RotationSettlementError, SiwcPeerClose,
};

impl CandidateLease {
    pub(crate) fn candidate_id(&self) -> &str {
        &self.candidate_id
    }

    pub(crate) fn has_dispatched(&self) -> bool {
        self.rotation_started.load(Ordering::Acquire)
    }

    pub(crate) fn limit_rate_limit_recovery(&self, window_ms: u64) {
        self.rotation_budget.limit_rate_limit_recovery(window_ms);
    }

    pub(crate) fn prefer_transient_retry(&self, allow_fallback: bool, window_ms: u64) {
        let revision = self.dispatched_token_revision();
        self.rotation_budget.prefer_retry_candidate(
            &self.candidate_id,
            &self.model,
            self.candidate_permission_revision,
            revision,
            allow_fallback,
            window_ms,
        );
    }

    pub(crate) fn retain_wire_authorization(&self, prepared: &PreparedAuthorization) {
        crate::poison::mutex(&self.dispatched_attempt).token_revision =
            prepared.token_revision.clone();
    }

    fn dispatched_token_revision(&self) -> Option<TokenDispatchRevision> {
        crate::poison::mutex(&self.dispatched_attempt)
            .token_revision
            .clone()
    }

    pub(crate) fn has_transient_retry(&self) -> bool {
        self.rotation_budget.retry_candidate_deadline().is_some()
    }

    /// The final scope/config/availability gate and the generation debit are
    /// one scheduler transaction. A lost race never consumes a generation.
    #[cfg(test)]
    pub(crate) fn begin_rotation_dispatch(
        &self,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        self.begin_rotation_dispatch_with_wire(false, None, None, || Some(()))
    }

    pub(crate) fn begin_rotation_dispatch_for(
        &self,
        prepared: &PreparedAuthorization,
        runtime: &GatewayRuntime,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        self.begin_rotation_websocket_dispatch_for(prepared, runtime, None)
    }

    pub(in crate::runtime) fn begin_rotation_websocket_dispatch_for(
        &self,
        prepared: &PreparedAuthorization,
        runtime: &GatewayRuntime,
        siwc_peer_close: Option<SiwcPeerClose>,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        self.begin_rotation_dispatch_with_wire(
            false,
            prepared.token_revision.as_ref(),
            siwc_peer_close,
            || prepared.dispatch_guard(runtime, &self.candidate_id),
        )
    }

    /// HTTP has no separate handshake: a rejected per-dispatch fence must
    /// consume neither its wire-attempt allowance nor a generation. WebSocket
    /// charges its connection attempt separately before sending the payload.
    #[cfg(test)]
    pub(crate) fn begin_rotation_http_dispatch(
        &self,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        self.begin_rotation_dispatch_with_wire(true, None, None, || Some(()))
    }

    pub(crate) fn begin_rotation_http_dispatch_for(
        &self,
        prepared: &PreparedAuthorization,
        runtime: &GatewayRuntime,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        self.begin_rotation_dispatch_with_wire(true, prepared.token_revision.as_ref(), None, || {
            prepared.dispatch_guard(runtime, &self.candidate_id)
        })
    }

    fn begin_rotation_dispatch_with_wire<G>(
        &self,
        charge_wire: bool,
        token_revision: Option<&TokenDispatchRevision>,
        siwc_peer_close: Option<SiwcPeerClose>,
        guard_authorization: impl FnOnce() -> Option<G>,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        let budget = &self.rotation_budget;
        let dispatch_result = budget.with_budget(|request_budget| {
            if charge_wire && !request_budget.can_start_wire() {
                return Err(RotationDispatchStartError::BudgetExhausted);
            }
            if self
                .retry_token_revision
                .as_ref()
                .is_some_and(|expected| Some(expected) != token_revision)
            {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            let candidate_scope = crate::poison::read(&self.principal_scope);
            if self.principal_scope_revision.0.load(Ordering::Acquire)
                != self.principal_scope_revision.1
            {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            // Keep the credential read lock until after scheduler admission
            // and both budget debits. Replacement cannot linearize between
            // authorization validation and the generation start.
            let _authorization =
                guard_authorization().ok_or(RotationDispatchStartError::CandidateChanged)?;
            let mut scheduler = crate::poison::mutex(&self.scheduler);
            let hidden_models = crate::poison::read(&self.hidden_models);
            if hidden_models.contains(&crate::model_id_key(&self.model)) {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            if self
                .image_bridge_revision
                .as_ref()
                .is_some_and(|(revision, captured)| revision.load(Ordering::Acquire) != *captured)
            {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            let now_ms = runtime_now_ms();
            if self.response_owner.as_ref().is_some_and(|(key, revision)| {
                scheduler.response_affinity_binding(key, now_ms).is_none_or(
                    |(owner, observed_revision)| {
                        owner != self.candidate_id || observed_revision != *revision
                    },
                )
            }) {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            if scheduler.candidate_permission_revision(&self.candidate_id)
                != self.candidate_permission_revision
            {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            if !scheduler.dispatch_visible(
                &self.candidate_id,
                &self.model,
                &self.allowed_protocols,
                &candidate_scope,
                now_ms,
            ) {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            let rotation_attempt =
                scheduler.begin_rotation_dispatch(self.reservation_id, request_budget, now_ms)?;
            if charge_wire {
                // Both budget counters are guarded by the same lock. The
                // availability check above makes this infallible.
                request_budget
                    .start_wire_attempt()
                    .expect("wire capacity was checked under the budget lock");
            }
            *crate::poison::mutex(&self.dispatched_attempt) = DispatchedAttempt {
                token_revision: token_revision.cloned(),
                siwc_peer_close,
            };
            Ok(rotation_attempt)
        });
        if dispatch_result.is_ok() {
            self.rotation_started.store(true, Ordering::Release);
            budget.record_member_attempt(&self.member_key);
        }
        dispatch_result
    }

    pub(crate) fn settle_rotation(
        &self,
        observation: RotationAttemptObservation,
        now_ms: u64,
    ) -> std::result::Result<Option<RotationSettlement>, RotationSettlementError> {
        self.settle_rotation_with(observation, now_ms, |_, _| {})
    }

    /// Reduce mandatory observations before making a released rotation permit
    /// visible to another admission. The callback runs under the same
    /// scheduler lock as settlement, never for duplicate or stale outcomes.
    pub(super) fn settle_rotation_with(
        &self,
        observation: RotationAttemptObservation,
        now_ms: u64,
        apply: impl FnOnce(&mut PoolScheduler, &mut RequestBudget),
    ) -> std::result::Result<Option<RotationSettlement>, RotationSettlementError> {
        self.settle_rotation_with_latency(observation, now_ms, None, apply)
    }

    fn settle_rotation_with_latency(
        &self,
        mut observation: RotationAttemptObservation,
        now_ms: u64,
        first_output_latency_ms: Option<u64>,
        apply: impl FnOnce(&mut PoolScheduler, &mut RequestBudget),
    ) -> std::result::Result<Option<RotationSettlement>, RotationSettlementError> {
        let budget = &self.rotation_budget;
        if self.rotation_settled.load(Ordering::Acquire) {
            return Ok(None);
        }
        let settlement_result = budget.with_budget(|request_budget| {
            if self.rotation_settled.load(Ordering::Acquire) {
                return Ok(None);
            }
            request_budget.observe_execution(observation.execution);
            let revision = {
                let dispatched = crate::poison::mutex(&self.dispatched_attempt);
                // A peer close counts against route health, not replay certainty.
                if observation.health == RotationHealthObservation::Unknown
                    && observation.execution.certainty != ExecutionCertainty::NotSent
                    && dispatched
                        .siwc_peer_close
                        .as_ref()
                        .is_some_and(SiwcPeerClose::observed)
                {
                    observation.health = RotationHealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    };
                }
                dispatched.token_revision.clone()
            };
            let authorization = revision.as_ref().and_then(TokenDispatchRevision::guard);
            let observation_owner_current = revision.is_none() || authorization.is_some();
            let mut scheduler = crate::poison::mutex(&self.scheduler);
            let settlement = scheduler.settle_rotation_with_latency(
                self.reservation_id,
                observation,
                request_budget,
                now_ms,
                first_output_latency_ms,
                observation_owner_current,
            )?;
            if settlement.observation_current {
                apply(&mut scheduler, request_budget);
            }
            self.rotation_settled.store(true, Ordering::Release);
            Ok(Some(settlement))
        });
        let settlement_result = settlement_result?;
        self.release();
        if matches!(
            observation.health,
            RotationHealthObservation::CountableTransient { .. }
        ) && settlement_result
            .as_ref()
            .is_some_and(|settlement| settlement.observation_current)
        {
            self.availability.notify_waiters();
        }
        Ok(settlement_result)
    }

    #[cfg(test)]
    pub(crate) fn settle_rotation_success(&self, now_ms: u64) {
        self.settle_rotation_success_with_latency(now_ms, None);
    }

    /// Success and its measured first output belong to this dispatched lease.
    /// Duplicate or superseded completions cannot update a replacement member.
    pub(crate) fn settle_rotation_success_with_latency(
        &self,
        now_ms: u64,
        first_output_latency_ms: Option<u64>,
    ) -> bool {
        let mut recovered = false;
        let _ = self.settle_rotation_with_latency(
            RotationAttemptObservation {
                execution: RotationExecutionObservation::committed(),
                health: RotationHealthObservation::Success,
            },
            now_ms,
            first_output_latency_ms,
            |scheduler, _| {
                scheduler.reset_shared_rate_limit_backoff(&self.candidate_id, &self.model, now_ms);
                recovered = scheduler.record_success(&self.candidate_id, &self.model, now_ms);
            },
        );
        recovered
    }

    #[cfg(test)]
    pub(crate) fn settle_rotation_transient(
        &self,
        provider_not_before_ms: Option<u64>,
        now_ms: u64,
    ) {
        let _ = self.settle_rotation(
            RotationAttemptObservation {
                execution: RotationExecutionObservation::not_sent(),
                health: if self.rotation_started.load(Ordering::Acquire) {
                    RotationHealthObservation::CountableTransient {
                        provider_not_before_ms,
                    }
                } else {
                    RotationHealthObservation::LocalError
                },
            },
            now_ms,
        );
    }

    pub(crate) fn settle_rotation_terminal(&self, now_ms: u64) {
        let _ = self.settle_rotation(
            RotationAttemptObservation {
                execution: RotationExecutionObservation::accepted(),
                health: RotationHealthObservation::ClientError,
            },
            now_ms,
        );
    }

    /// A driver proved an explicit per-execution compatibility rejection and
    /// a supported repair. It may release the lease without blocking health.
    pub(crate) fn settle_rotation_repair(&self, now_ms: u64) {
        let _ = self.settle_rotation(
            RotationAttemptObservation {
                execution: RotationExecutionObservation::not_sent(),
                health: RotationHealthObservation::ClientError,
            },
            now_ms,
        );
        self.allow_rotation_repair();
    }

    pub(crate) fn allow_rotation_repair(&self) {
        self.rotation_budget.allow_member_repair(&self.member_key);
    }

    pub(crate) fn settle_rotation_unknown(&self, now_ms: u64) {
        let _ = self.settle_rotation(
            RotationAttemptObservation {
                execution: RotationExecutionObservation::unknown(),
                health: RotationHealthObservation::Unknown,
            },
            now_ms,
        );
    }

    pub(crate) fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        // Match settlement's budget -> scheduler lock order. A started lease
        // without an explicit result is cancellation with an unknown outcome.
        {
            let budget = &self.rotation_budget;
            if !self.rotation_settled.swap(true, Ordering::AcqRel) {
                budget.with_budget(|request_budget| {
                    let revision = self.dispatched_token_revision();
                    let authorization = revision.as_ref().and_then(TokenDispatchRevision::guard);
                    let observation_owner_current = revision.is_none() || authorization.is_some();
                    let mut scheduler = crate::poison::mutex(&self.scheduler);
                    if self.rotation_started.load(Ordering::Acquire) {
                        request_budget.observe_execution(RotationExecutionObservation::unknown());
                        let _ = scheduler.cancel_rotation(
                            self.reservation_id,
                            request_budget,
                            crate::unix_time_ms(),
                            observation_owner_current,
                        );
                    } else {
                        let _ = scheduler.release_rotation_unstarted(self.reservation_id);
                    }
                });
            }
        }
        let runtime_activity = {
            let mut scheduler = crate::poison::mutex(&self.scheduler);
            let released = scheduler.release_reservation(self.reservation_id);
            if !released {
                None
            } else {
                let (in_flight, active_request_count, active_models) =
                    scheduler.runtime_activity_for(&self.candidate_id);
                Some(RuntimeActivitySnapshot {
                    runtime_id: self.activity_runtime_id,
                    revision: self.activity_revision.fetch_add(1, Ordering::AcqRel) + 1,
                    candidate_id: self.candidate_id.clone(),
                    member_key: self.member_key.clone(),
                    in_flight,
                    active_request_count,
                    active_models,
                })
            }
        };
        if let Some(runtime_activity) = runtime_activity {
            self.availability.capacity_released();
            let callback = self
                .activity_callback
                .lock()
                .ok()
                .map(|callback| callback.clone());
            if let Some(callback) = callback {
                callback(runtime_activity);
            }
        }
    }
}
