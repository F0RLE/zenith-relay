use super::{HostedExecutionError, Metrics, Resource, RotationEngine, now_ms};
use crate::inference::dispatch_queue::DispatchQueue;
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use zenith_relay_core::{
    gateway::hosted::{HostedGeneration, HostedTerminalKind, HostedUnknown},
    scheduler::rotation::{ExternalOutcome, LeaseId},
};

pub(in crate::inference) fn transient_status(error: HostedExecutionError) -> Option<u16> {
    match error {
        HostedExecutionError::UpstreamStatus(status)
        | HostedExecutionError::ServiceStatus { status, .. }
            if matches!(status, 500 | 502 | 503 | 504 | 529) =>
        {
            Some(status)
        }
        HostedExecutionError::OutcomeUnknown(HostedUnknown::MessagesOverloaded) => Some(529),
        _ => None,
    }
}

/// PostgreSQL owns the physical claim. This reservation only holds local
/// capacity and supplies soft ranking evidence after a confirmed claim.
pub(in crate::inference) struct Slot {
    engine: Arc<Mutex<RotationEngine>>,
    lease: Option<LeaseId>,
    metrics: Arc<Metrics>,
    queue: Arc<DispatchQueue>,
    resource: Resource,
    claimed_at: OnceLock<Instant>,
    first_read_pause: Option<Instant>,
}

impl Slot {
    pub(super) fn new(
        engine: Arc<Mutex<RotationEngine>>,
        lease: LeaseId,
        metrics: Arc<Metrics>,
        queue: Arc<DispatchQueue>,
        resource: Resource,
    ) -> Self {
        Self {
            engine,
            lease: Some(lease),
            metrics,
            queue,
            resource,
            claimed_at: OnceLock::new(),
            first_read_pause: None,
        }
    }

    pub(in crate::inference) fn read_pause(&mut self) {
        self.first_read_pause.get_or_insert_with(Instant::now);
    }

    pub(in crate::inference) fn claimed(&self) {
        if self.claimed_at.set(Instant::now()).is_ok()
            && let Some(lease) = self.lease
            && let Ok(mut engine) = self.engine.lock()
        {
            engine.confirm_external_claim_at(lease, now_ms());
        }
    }

    pub(in crate::inference) fn terminal(
        &mut self,
        kind: HostedTerminalKind,
        generation: Option<HostedGeneration>,
    ) {
        if kind != HostedTerminalKind::Completed || self.lease.is_none() {
            return;
        }
        let first_output_ms = generation.and_then(|generation| {
            let at = generation.first_token_at;
            if self.first_read_pause.is_some_and(|pause| pause < at) {
                return None;
            }
            let elapsed = at.checked_duration_since(*self.claimed_at.get()?)?;
            self.metrics.first_output(elapsed);
            u64::try_from(elapsed.as_millis()).ok()
        });
        self.finish(ExternalOutcome::Completed { first_output_ms });
    }

    pub(in crate::inference) fn error(&mut self, error: HostedExecutionError) {
        // Do not penalize a supplier for queueing, client disconnects,
        // ambiguous execution, invalid input, billing or provider quota.
        if transient_status(error).is_some() {
            self.finish(ExternalOutcome::TransientFailure);
        }
    }

    fn finish(&mut self, outcome: ExternalOutcome) {
        if let Some(start) = self.claimed_at.get()
            && let Some(lease) = self.lease.take()
        {
            let elapsed = self
                .first_read_pause
                .is_none()
                .then(|| start.elapsed().as_millis() as u64);
            if let Ok(mut engine) = self.engine.lock() {
                engine.finish_timed_external_reservation(lease, outcome, now_ms(), elapsed);
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take()
            && let Ok(mut engine) = self.engine.lock()
        {
            if self.claimed_at.get().is_some() {
                engine.finish_external_reservation(lease, ExternalOutcome::Unscored, now_ms());
            } else {
                engine.release_unstarted(lease);
                drop(engine);
                if self.queue.unstarted_released(&self.resource) {
                    self.metrics.local_wakeup();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, time::Duration};
    use zenith_relay_core::scheduler::rotation::{RequestId, RotationCandidate, RotationRequest};

    fn pool() -> Arc<Mutex<RotationEngine>> {
        let mut engine = RotationEngine::default();
        for id in ["a", "b"] {
            engine
                .upsert(RotationCandidate::new(id, "text", "model"))
                .unwrap();
        }
        Arc::new(Mutex::new(engine))
    }

    fn reserve(engine: &Arc<Mutex<RotationEngine>>, owner: Option<&str>) -> (String, Slot) {
        let mut request = RotationRequest::new(RequestId(1), "text", "model");
        request.owner = owner.map(str::to_owned);
        let prices = BTreeMap::from([("a".into(), 1), ("b".into(), 1)]);
        request.preferred = Some("a".to_owned());
        let lease = engine
            .lock()
            .unwrap()
            .reserve_priced(&request, &prices, now_ms())
            .unwrap();
        (
            lease.candidate_id,
            Slot::new(
                engine.clone(),
                lease.lease_id,
                Arc::default(),
                Arc::default(),
                Resource::Source(uuid::Uuid::nil()),
            ),
        )
    }

    #[test]
    fn only_a_confirmed_claim_keeps_its_turn_after_cancellation() {
        let engine = pool();
        engine
            .lock()
            .unwrap()
            .set_mode(zenith_relay_core::scheduler::rotation::RotationMode::RoundRobin);
        assert_eq!(reserve(&engine, None).0, "a");
        let (id, slot) = reserve(&engine, None);
        assert_eq!(id, "a");
        slot.claimed();
        slot.claimed();
        drop(slot);
        assert_eq!(reserve(&engine, None).0, "b");
        assert_eq!(engine.lock().unwrap().active_leases(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn only_returning_an_unstarted_lease_wakes_a_local_miss_before_settlement() {
        let engine = pool();
        for claimed in [false, true] {
            let (_, slot) = reserve(&engine, None);
            let queue = slot.queue.clone();
            let id = uuid::Uuid::nil();
            let waiter = queue.register(id, id).unwrap();
            let turn = waiter.turn().await.unwrap();
            turn.park_local([Resource::Source(id)].into_iter());
            if claimed {
                slot.claimed();
            }
            let start = tokio::time::Instant::now();
            drop(slot);
            let next = waiter.turn().await.unwrap();
            assert_eq!(tokio::time::Instant::now() == start, !claimed);
            assert_eq!(engine.lock().unwrap().active_leases(), 0);
            drop(next);
        }
    }

    #[test]
    fn only_repeated_confirmed_supplier_errors_displace_an_equally_priced_warm_route() {
        let engine = pool();
        let overload = HostedExecutionError::UpstreamStatus(503);
        {
            let (_, mut slot) = reserve(&engine, None);
            slot.error(overload);
        }
        for error in [
            HostedExecutionError::Cooldown(100),
            HostedExecutionError::UpstreamStatus(400),
            HostedExecutionError::OutcomeUnknown(HostedUnknown::ReadInterrupted),
        ] {
            let (id, mut slot) = reserve(&engine, None);
            assert_eq!(id, "a");
            slot.claimed();
            slot.error(error);
        }
        let (id, mut slot) = reserve(&engine, None);
        assert_eq!(id, "a");
        slot.claimed();
        slot.error(overload);
        slot.terminal(HostedTerminalKind::Completed, None);
        assert_eq!(engine.lock().unwrap().in_flight("a"), 0);
        let (id, mut second) = reserve(&engine, None);
        assert_eq!(id, "a");
        second.claimed();
        second.error(overload);
        assert_eq!(reserve(&engine, None).0, "b");
        assert_eq!(reserve(&engine, Some("a")).0, "a");
    }

    #[test]
    fn only_verified_unpaused_streams_supply_latency_after_the_claim() {
        let engine = pool();
        for (id, ms, paused) in [("b", 100, false), ("a", 500, true), ("a", 500, false)] {
            for _ in 0..20 {
                let (_, mut slot) = reserve(&engine, Some(id));
                slot.claimed();
                let start = *slot.claimed_at.get().unwrap();
                if paused {
                    slot.first_read_pause = Some(start);
                }
                slot.terminal(
                    HostedTerminalKind::Completed,
                    Some(HostedGeneration {
                        first_token_at: start + Duration::from_millis(ms),
                        duration_ms: 20,
                        output_tokens: 10,
                    }),
                );
                let mut samples = String::new();
                drop(slot.metrics.quote.start());
                slot.metrics.write_metrics(&mut samples);
                assert!(samples.contains(&format!(
                    "routing_seconds_count{{stage=\"first_output\"}} {}\n",
                    u8::from(!paused)
                )));
            }
            let expected = if id == "a" && !paused { "b" } else { "a" };
            assert_eq!(reserve(&engine, None).0, expected);
            assert_eq!(reserve(&engine, Some("a")).0, "a");
        }
    }
}
