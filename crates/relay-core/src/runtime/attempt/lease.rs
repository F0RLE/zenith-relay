use super::super::*;
use super::{
    CandidateLease, DispatchedAttempt, ExecutionCertainty, RequestBudget, RotationAttemptId,
    RotationAttemptObservation, RotationDispatchStartError, RotationExecutionObservation,
    RotationHealthObservation, RotationSettlement, RotationSettlementError, SiwcPeerClose,
};
use crate::scheduler::rotation::{DispatchCharge, RotationRequest};

impl CandidateLease {
    pub(crate) fn candidate_id(&self) -> &str {
        &self.candidate_id
    }

    pub(crate) fn has_dispatched(&self) -> bool {
        self.rotation_started.load(Ordering::Acquire)
    }

    /// Only the classified close of this dispatch, never the peer's reason.
    pub(crate) fn siwc_peer_close(&self) -> Option<crate::usage::WebsocketStreamDetail> {
        crate::poison::mutex(&self.dispatched_attempt)
            .siwc_peer_close
            .as_ref()?
            .get()
            .copied()
    }

    pub(crate) fn limit_rate_limit_recovery(&self, window_ms: u64) {
        self.rotation_budget.limit_rate_limit_recovery(window_ms);
    }

    pub(crate) fn limit_siwc_quota_recovery(&self, window_ms: u64) {
        self.rotation_budget.limit_siwc_quota_recovery(window_ms);
    }

    pub(crate) fn allow_quota_handoff(&self) {
        if self.has_dispatched() && crate::poison::mutex(&self.scheduler).allows_quota_handoff() {
            self.rotation_budget
                .with_budget(|budget| budget.allow_quota_handoff(self.siwc_text));
        }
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
        self.begin_rotation_dispatch_with_charge(DispatchCharge::GenerationOnly, None, None, || {
            Some(())
        })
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
        self.begin_rotation_dispatch_with_charge(
            DispatchCharge::GenerationOnly,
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
        self.begin_rotation_dispatch_with_charge(
            DispatchCharge::GenerationAndWire,
            None,
            None,
            || Some(()),
        )
    }

    pub(crate) fn begin_rotation_http_dispatch_for(
        &self,
        prepared: &PreparedAuthorization,
        runtime: &GatewayRuntime,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        self.begin_rotation_dispatch_with_charge(
            DispatchCharge::GenerationAndWire,
            prepared.token_revision.as_ref(),
            None,
            || prepared.dispatch_guard(runtime, &self.candidate_id),
        )
    }

    fn begin_rotation_dispatch_with_charge<G>(
        &self,
        charge: DispatchCharge,
        token_revision: Option<&TokenDispatchRevision>,
        siwc_peer_close: Option<SiwcPeerClose>,
        guard_authorization: impl FnOnce() -> Option<G>,
    ) -> std::result::Result<RotationAttemptId, RotationDispatchStartError> {
        let budget = &self.rotation_budget;
        budget.start_member_dispatch(&self.member_key, |request_budget| {
            if request_budget.siwc_handoff() && !self.siwc_text {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            if charge == DispatchCharge::GenerationAndWire && !request_budget.can_start_wire() {
                return Err(RotationDispatchStartError::BudgetExhausted);
            }
            if self
                .retry_token_revision
                .as_ref()
                .is_some_and(|expected| Some(expected) != token_revision)
            {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            let scope = self.principal_access.scope_read();
            if scope.revision() != self.principal_scope_revision {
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
                scope.candidates(),
                now_ms,
            ) {
                return Err(RotationDispatchStartError::CandidateChanged);
            }
            let rotation_attempt = scheduler.begin_rotation_dispatch(
                self.reservation_id,
                request_budget,
                now_ms,
                charge,
            )?;
            *crate::poison::mutex(&self.dispatched_attempt) = DispatchedAttempt {
                token_revision: token_revision.cloned(),
                siwc_peer_close,
                cache_read: None,
            };
            self.rotation_started.store(true, Ordering::Release);
            Ok(rotation_attempt)
        })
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
                    && let Some(detail) = dispatched.siwc_peer_close.as_ref().and_then(|c| c.get())
                {
                    observation.health = match detail {
                        crate::usage::WebsocketStreamDetail::CloseInternal => {
                            RotationHealthObservation::SiwcInternalClose
                        }
                        _ => RotationHealthObservation::CountableTransient {
                            provider_not_before_ms: None,
                        },
                    };
                }
                dispatched.token_revision.clone()
            };
            let authorization = revision.as_ref().and_then(TokenDispatchRevision::guard);
            let observation_owner_current = revision.is_none() || authorization.is_some();
            let mut scheduler = crate::poison::mutex(&self.scheduler);
            let settlement = scheduler.settle_rotation_with_context(
                self.reservation_id,
                observation,
                request_budget,
                now_ms,
                crate::scheduler::rotation::SettlementContext {
                    first_output_latency_ms,
                    observation_owner_current,
                    revision: revision.as_ref(),
                },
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
                | RotationHealthObservation::SiwcInternalClose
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
        self.settle_rotation_success_with_usage(now_ms, first_output_latency_ms, None)
    }

    pub(crate) fn settle_rotation_success_with_usage(
        &self,
        now_ms: u64,
        first_output_latency_ms: Option<u64>,
        cache: Option<(u64, u64)>,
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
                if self.prompt_owner.is_some()
                    && let Some((input, cached)) = cache
                {
                    // Measured large-prefix reads only. Neither request size nor
                    // continuation/delta transport is proof of a cache hit.
                    let units = RotationRequest::measured_read_units(input, cached);
                    crate::poison::mutex(&self.dispatched_attempt).cache_read =
                        Some((now_ms, units));
                }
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
            scheduler
                .release_reservation(self.reservation_id)
                .then(|| self.capture_activity(&scheduler))
        };
        if let Some(runtime_activity) = runtime_activity {
            self.availability.capacity_released();
            self.emit_activity(runtime_activity);
        }
    }

    pub(in crate::runtime) fn publish_activity(&self) {
        let activity = self.capture_activity(&crate::poison::mutex(&self.scheduler));
        self.emit_activity(activity);
    }

    fn capture_activity(&self, scheduler: &PoolScheduler) -> RuntimeActivitySnapshot {
        let (in_flight, active_request_count, active_models) =
            scheduler.runtime_activity_for(&self.candidate_id);
        RuntimeActivitySnapshot {
            runtime_id: self.activity_runtime_id,
            revision: self.activity_revision.fetch_add(1, Ordering::AcqRel) + 1,
            candidate_id: self.candidate_id.clone(),
            member_key: self.member_key.clone(),
            in_flight,
            active_request_count,
            active_models,
        }
    }

    fn emit_activity(&self, activity: RuntimeActivitySnapshot) {
        let callback = self
            .activity_callback
            .lock()
            .ok()
            .map(|callback| callback.clone());
        if let Some(callback) = callback {
            callback(activity);
        }
    }
}
