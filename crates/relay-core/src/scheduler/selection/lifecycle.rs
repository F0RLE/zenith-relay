//! Dispatch and settlement bridge to the sole rotation lease owner.

use super::*;
use crate::scheduler::rotation::{
    DispatchCharge, DispatchStartError, SettlementContext, SiwcIncident,
};

impl PoolScheduler {
    pub(crate) fn siwc_incidents(&mut self, now_ms: u64) -> Vec<SiwcIncident> {
        self.sync_all_rotation_candidates();
        self.rotation.siwc_incidents(now_ms)
    }

    pub(crate) fn restore_siwc_incident(&mut self, incident: SiwcIncident) {
        self.sync_all_rotation_candidates();
        self.rotation.restore_siwc_incident(incident);
    }

    pub(crate) fn allows_quota_handoff(&self) -> bool {
        self.rotation.mode() == RotationMode::Automatic
    }

    pub(crate) fn begin_rotation_dispatch(
        &mut self,
        reservation_id: ReservationId,
        budget: &mut RotationRequestBudget,
        now_ms: u64,
        charge: DispatchCharge,
    ) -> Result<RotationAttemptId, DispatchStartError> {
        if self.retired {
            return Err(DispatchStartError::CandidateChanged);
        }
        self.sync_all_rotation_candidates();
        let lease = self
            .rotation_leases
            .get(&reservation_id)
            .ok_or(DispatchStartError::UnknownLease)?;
        let account = self
            .candidates
            .get(&lease.candidate_id)
            .is_some_and(|candidate| candidate.supply_class() == SupplyClass::Subscription);
        if (budget.account_only && !account)
            || (budget.quota_handoff() && !self.allows_quota_handoff())
        {
            return Err(DispatchStartError::CandidateChanged);
        }
        let attempt =
            self.rotation
                .begin_transport_dispatch(lease.lease_id, budget, now_ms, charge)?;
        budget.account_only |= account && self.automatic_account_boundary();
        self.record_reservation_dispatch(reservation_id);
        Ok(attempt)
    }

    pub(crate) fn circuit_state_for(&self, candidate_id: &str, model: &str) -> (u32, Option<u64>) {
        let states = [
            RotationOperation::Text,
            RotationOperation::Image,
            RotationOperation::Compaction,
        ]
        .map(|operation| {
            self.rotation
                .circuit(candidate_id, &Self::rotation_route_key(model, operation))
        });
        (
            states
                .iter()
                .map(|s| s.failure_streak)
                .max()
                .unwrap_or_default(),
            states.iter().filter_map(|s| s.not_before_ms).max(),
        )
    }

    #[cfg(test)]
    pub(crate) fn settle_rotation(
        &mut self,
        reservation_id: ReservationId,
        observation: RotationAttemptObservation,
        budget: &RotationRequestBudget,
        now_ms: u64,
    ) -> Result<RotationSettlement, RotationSettlementError> {
        self.settle_rotation_with_context(
            reservation_id,
            observation,
            budget,
            now_ms,
            SettlementContext {
                first_output_latency_ms: None,
                observation_owner_current: true,
                revision: None,
            },
        )
    }

    pub(crate) fn settle_rotation_with_context(
        &mut self,
        reservation_id: ReservationId,
        observation: RotationAttemptObservation,
        budget: &RotationRequestBudget,
        now_ms: u64,
        context: SettlementContext<'_>,
    ) -> Result<RotationSettlement, RotationSettlementError> {
        let lease = self
            .rotation_leases
            .get(&reservation_id)
            .cloned()
            .ok_or(RotationSettlementError::UnknownLease)?;
        let settlement = self.rotation.settle_with_context(
            lease.lease_id,
            observation,
            budget,
            now_ms,
            context,
        )?;
        self.forget_rotation_lease(reservation_id);
        Ok(settlement)
    }

    pub(crate) fn cancel_rotation(
        &mut self,
        reservation_id: ReservationId,
        budget: &RotationRequestBudget,
        now_ms: u64,
        observation_owner_current: bool,
    ) -> Result<RotationSettlement, RotationSettlementError> {
        self.settle_rotation_with_context(
            reservation_id,
            RotationAttemptObservation {
                execution: crate::scheduler::rotation::ExecutionObservation::unknown(),
                health: crate::scheduler::rotation::HealthObservation::Cancelled,
            },
            budget,
            now_ms,
            SettlementContext {
                first_output_latency_ms: None,
                observation_owner_current,
                revision: None,
            },
        )
    }

    pub(crate) fn release_rotation_unstarted(&mut self, reservation_id: ReservationId) -> bool {
        let Some(lease) = self.rotation_leases.get(&reservation_id).cloned() else {
            return false;
        };
        let released = self.rotation.release_unstarted(lease.lease_id);
        if released {
            self.forget_rotation_lease(reservation_id);
        }
        released
    }

    fn forget_rotation_lease(&mut self, reservation: ReservationId) {
        if let Some(lease) = self.rotation_leases.remove(&reservation)
            && lease.route_key.ends_with(":Image")
        {
            self.candidates.mark_for_rotation(&lease.candidate_id);
        }
    }
}
