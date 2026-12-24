//! Incident-scoped outcomes, circuit transitions and bounded recovery pacing.

use super::*;

const INTERNAL_CLOSE_PAUSE_MS: u64 = 5 * 60_000;
const MAX_INTERNAL_CLOSE_PAUSE_MS: u64 = 30 * 60_000;
// A spare may see traffic only when another subscription runs out.
const INTERNAL_CLOSE_WINDOW_MS: u64 = 30 * 60_000;

/// The ordinary transient streak expires before a quarantined route can
/// probe. Keep the stronger evidence on the same fenced circuit until success.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum InternalCloses {
    #[default]
    Clear,
    Single {
        at_ms: u64,
        request: RequestId,
    },
    Quarantined {
        failures: u32,
        at_ms: u64,
    },
    Recovered {
        at_ms: u64,
    },
}

impl InternalCloses {
    pub(super) fn quarantined(self) -> bool {
        matches!(self, Self::Quarantined { .. })
    }

    fn observe(&mut self, lease: &LeaseRuntime, now_ms: u64) {
        *self = match *self {
            Self::Single { request, .. } if request == lease.request_id => return,
            Self::Single { at_ms, .. }
                if now_ms.saturating_sub(at_ms) <= INTERNAL_CLOSE_WINDOW_MS =>
            {
                Self::Quarantined {
                    failures: 2,
                    at_ms: now_ms,
                }
            }
            // In-flight siblings can open the incident, not multiply its delay.
            Self::Quarantined { failures, .. } if lease.recovery => Self::Quarantined {
                failures: failures.saturating_add(1),
                at_ms: now_ms,
            },
            Self::Quarantined { .. } => return,
            _ => Self::Single {
                at_ms: now_ms,
                request: lease.request_id,
            },
        };
    }

    pub(super) fn pause_ms(self) -> u64 {
        match self {
            Self::Quarantined { failures, .. } => (INTERNAL_CLOSE_PAUSE_MS
                << failures.saturating_sub(2).min(3))
            .min(MAX_INTERNAL_CLOSE_PAUSE_MS),
            _ => 0,
        }
    }

    fn success(&mut self, now_ms: u64) {
        match self {
            Self::Quarantined { .. } => *self = Self::Recovered { at_ms: now_ms },
            Self::Single { .. } => *self = Self::Clear,
            _ => {}
        }
    }
}

impl CircuitRuntime {
    pub(super) fn internal_close_evidence(&self, now_ms: u64) -> Option<SiwcInternalCloseEvidence> {
        use SiwcInternalCloseState as State;
        let (state, failures, observed_at_ms) = match self.internal_closes {
            InternalCloses::Single { at_ms, .. }
                if now_ms.saturating_sub(at_ms) <= INTERNAL_CLOSE_WINDOW_MS =>
            {
                (State::Observed, 1, at_ms)
            }
            InternalCloses::Quarantined { failures, at_ms } => {
                let state = if self.half_open_lease.is_some() {
                    State::Probing
                } else if self.not_before_ms.is_some_and(|until| until > now_ms) {
                    State::Quarantined
                } else {
                    State::ProbeDue
                };
                (state, failures, at_ms)
            }
            InternalCloses::Recovered { at_ms }
                if now_ms.saturating_sub(at_ms) <= FAILURE_WINDOW_MS =>
            {
                (State::Recovered, 0, at_ms)
            }
            _ => return None,
        };
        Some(SiwcInternalCloseEvidence {
            state,
            failures,
            observed_at_ms,
            not_before_ms: self.not_before_ms,
        })
    }
}

// The wave already knows its route. Look up members by borrowed ID without
// copying two strings per lookup. Only the registry determines visit order.
#[derive(Clone, Debug, Default)]
pub(super) struct RouteHistory<T>(BTreeMap<String, HashMap<String, T>>);

impl<T: Default> RouteHistory<T> {
    pub(super) fn entries(&self) -> impl Iterator<Item = (&str, &str, &T)> {
        self.0.iter().flat_map(|(route, members)| {
            members
                .iter()
                .map(move |(id, value)| (id.as_str(), route.as_str(), value))
        })
    }

    pub(super) fn get(&self, id: &str, route: &str) -> Option<&T> {
        self.0.get(route)?.get(id)
    }

    pub(super) fn get_mut(&mut self, id: &str, route: &str) -> Option<&mut T> {
        self.0.get_mut(route)?.get_mut(id)
    }

    pub(super) fn ensure(&mut self, id: &str, route: &str) -> &mut T {
        self.0
            .entry(route.to_owned())
            .or_default()
            .entry(id.to_owned())
            .or_default()
    }

    pub(super) fn retain_routes(&mut self, id: &str, keep: impl Fn(&str) -> bool) {
        self.0.retain(|route, members| {
            if !keep(route) {
                members.remove(id);
            }
            !members.is_empty()
        });
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.values().map(HashMap::len).sum()
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl RotationEngine {
    pub(super) fn decayed_failure_score(&self, health: &HealthRuntime, now_ms: u64) -> u32 {
        let elapsed = health
            .observed_at_ms
            .map(|observed_at_ms| now_ms.saturating_sub(observed_at_ms))
            .unwrap_or_default();
        let mut score = health.failure_score_milli;
        for _ in 0..(elapsed / HEALTH_HALF_LIFE_MS).min(16) {
            score /= 2;
        }
        score
    }

    pub(super) fn observe_health(
        &mut self,
        candidate_id: &str,
        route_key: &str,
        observation: HealthObservation,
        now_ms: u64,
    ) {
        if !matches!(
            observation,
            HealthObservation::Success
                | HealthObservation::CountableTransient { .. }
                | HealthObservation::SiwcInternalClose
        ) {
            return;
        }
        let health = self.health.ensure(candidate_id, route_key);
        let elapsed = health
            .observed_at_ms
            .map(|observed_at_ms| now_ms.saturating_sub(observed_at_ms))
            .unwrap_or_default();
        for _ in 0..(elapsed / HEALTH_HALF_LIFE_MS).min(16) {
            health.failure_score_milli /= 2;
        }
        match observation {
            HealthObservation::CountableTransient { .. } | HealthObservation::SiwcInternalClose => {
                let alpha = HEALTH_EWMA_ALPHA_MILLI;
                health.failure_score_milli = health
                    .failure_score_milli
                    .saturating_mul(1_000 - alpha)
                    .saturating_add(1_000_u32.saturating_mul(alpha))
                    / 1_000;
            }
            HealthObservation::Success => {
                health.failure_score_milli = health
                    .failure_score_milli
                    .saturating_mul(1_000 - HEALTH_EWMA_ALPHA_MILLI)
                    / 1_000;
            }
            HealthObservation::Busy
            | HealthObservation::Cancelled
            | HealthObservation::ClientError
            | HealthObservation::LocalError
            | HealthObservation::MonitoringFailure
            | HealthObservation::Unknown => return,
        }
        health.observed_at_ms = Some(now_ms);
    }

    pub(super) fn observe_first_output_latency(
        &mut self,
        candidate_id: &str,
        route_key: &str,
        reasoning: Option<crate::usage::ReasoningLevel>,
        first_output_latency_ms: Option<u64>,
        now_ms: u64,
    ) {
        let health = self
            .health
            .ensure(candidate_id, route_key)
            .latency
            .entry(reasoning)
            .or_default();
        health
            .latency_window
            .observe(first_output_latency_ms, now_ms);
        let Some(first_output_latency_ms) = first_output_latency_ms else {
            return;
        };
        let previous = health.first_output_latency_ms.filter(|_| {
            crate::quota::observation_is_fresh(
                health.latency_observed_at_ms,
                now_ms,
                HEALTH_HALF_LIFE_MS,
            )
        });
        health.first_output_latency_ms = Some(match previous {
            Some(previous) => {
                let alpha = u64::from(HEALTH_EWMA_ALPHA_MILLI);
                previous
                    .saturating_mul(1_000 - alpha)
                    .saturating_add(first_output_latency_ms.saturating_mul(alpha))
                    / 1_000
            }
            None => first_output_latency_ms,
        });
        health.latency_observed_at_ms = Some(now_ms);
    }

    pub(crate) fn latency_diagnostics(
        &self,
        candidate_id: &str,
        route_key: &str,
        reasoning: Option<crate::usage::ReasoningLevel>,
        now_ms: u64,
    ) -> RouteLatencyDiagnostics {
        self.health
            .get(candidate_id, route_key)
            .and_then(|health| health.latency.get(&reasoning))
            .map_or_else(
                || LatencyWindow::default().snapshot(now_ms),
                |health| health.latency_window.snapshot(now_ms),
            )
    }

    pub(crate) fn internal_close_probe(
        &self,
        candidate_id: &str,
        route_key: &str,
        now_ms: u64,
    ) -> bool {
        self.circuits
            .get(candidate_id, route_key)
            .and_then(|c| c.internal_close_evidence(now_ms))
            .is_some_and(|e| {
                matches!(
                    e.state,
                    SiwcInternalCloseState::Observed | SiwcInternalCloseState::ProbeDue
                )
            })
    }

    pub fn circuit(&self, candidate_id: &str, route_key: &str) -> CircuitSnapshot {
        self.circuits.get(candidate_id, route_key).map_or_else(
            || CircuitRuntime::default().snapshot(),
            CircuitRuntime::snapshot,
        )
    }

    pub(super) fn update_circuit(
        &mut self,
        lease: &LeaseRuntime,
        health: HealthObservation,
        now_ms: u64,
        revision: Option<&crate::accounts::TokenDispatchRevision>,
    ) -> (CircuitSnapshot, bool) {
        let circuit = self.circuits.ensure(&lease.candidate_id, &lease.route_key);
        if circuit.incident != lease.circuit_incident {
            // Each accepted success advances both counters; a failure or
            // recovery abort advances only the epoch. Concurrent successes
            // still supply measurements and recovery credit when no such
            // transition intervened, without reopening an older incident.
            let only_successes_since_dispatch = circuit
                .epoch
                .checked_sub(lease.circuit_epoch)
                .zip(circuit.incident.checked_sub(lease.circuit_incident))
                .is_some_and(|(transitions, successes)| transitions == successes);
            let counted = health == HealthObservation::Success
                && circuit.state == CircuitState::Closed
                && only_successes_since_dispatch;
            return (circuit.snapshot(), counted);
        }
        if circuit.half_open_lease == Some(lease.lease_id) {
            circuit.half_open_lease = None;
        }
        let mut counted = false;
        match health {
            HealthObservation::Success => {
                if circuit.epoch != lease.circuit_epoch {
                    // A newer failure/refresh superseded this attempt. Its
                    // late success must not close the new circuit or shorten
                    // a cooldown.
                    if lease.recovery {
                        circuit.state = CircuitState::Open;
                    }
                    return (circuit.snapshot(), false);
                }
                counted = true;
                circuit.state = CircuitState::Closed;
                circuit.failure_streak = 0;
                circuit.counted_requests.clear();
                circuit.internal_closes.success(now_ms);
                circuit.close_revision = None;
                circuit.not_before_ms = None;
                circuit.epoch = circuit.epoch.saturating_add(1);
                circuit.incident = circuit.incident.saturating_add(1);
                circuit.last_failure_at_ms = None;
                circuit.last_transition = CircuitTransition::Success;
            }
            HealthObservation::CountableTransient { .. } | HealthObservation::SiwcInternalClose => {
                let provider_not_before_ms = match health {
                    HealthObservation::CountableTransient {
                        provider_not_before_ms,
                    } => provider_not_before_ms,
                    _ => None,
                };
                if circuit
                    .last_failure_at_ms
                    .is_some_and(|at| now_ms.saturating_sub(at) > FAILURE_WINDOW_MS)
                {
                    circuit.failure_streak = 0;
                    circuit.counted_requests.clear();
                }
                if !circuit.counted_requests.insert(lease.request_id) {
                    if lease.recovery {
                        circuit.state = CircuitState::Open;
                        circuit.not_before_ms = Some(
                            now_ms
                                .saturating_add(FIRST_TRANSIENT_PACING_MS)
                                .max(provider_not_before_ms.unwrap_or_default())
                                .max(circuit.not_before_ms.unwrap_or_default()),
                        );
                    }
                    return (circuit.snapshot(), false);
                }
                counted = true;
                // Only recent independent requests matter after the
                // threshold. Do not retain every failed RequestId forever.
                if circuit.counted_requests.len() > 64 {
                    circuit.counted_requests.pop_first();
                }
                circuit.failure_streak = circuit.failure_streak.saturating_add(1);
                circuit.last_failure_at_ms = Some(now_ms);
                if health == HealthObservation::SiwcInternalClose {
                    if circuit.close_revision.as_ref() != revision {
                        circuit.internal_closes = InternalCloses::Clear;
                    }
                    circuit.internal_closes.observe(lease, now_ms);
                    circuit.close_revision = revision.cloned();
                }
                let local_not_before = now_ms.saturating_add(
                    failure_backoff_ms(circuit.failure_streak)
                        .max(circuit.internal_closes.pause_ms()),
                );
                let not_before_ms = provider_not_before_ms
                    .unwrap_or_default()
                    .max(local_not_before)
                    .max(circuit.not_before_ms.unwrap_or_default());
                circuit.not_before_ms = Some(not_before_ms);
                circuit.epoch = circuit.epoch.saturating_add(1);
                circuit.last_transition = CircuitTransition::Failure;
                circuit.state = if lease.recovery
                    || circuit.internal_closes.quarantined()
                    || circuit.failure_streak >= CIRCUIT_FAILURE_THRESHOLD
                {
                    CircuitState::Open
                } else {
                    CircuitState::Degraded
                };
            }
            HealthObservation::Cancelled
            | HealthObservation::Busy
            | HealthObservation::ClientError
            | HealthObservation::LocalError
            | HealthObservation::MonitoringFailure
            | HealthObservation::Unknown => {
                if lease.recovery {
                    // A canceled/unknown recovery attempt does not vote as a
                    // failure, but it must not leave the one-permit gate stuck.
                    circuit.state = CircuitState::Open;
                    circuit.not_before_ms = Some(
                        now_ms
                            .saturating_add(FIRST_TRANSIENT_PACING_MS)
                            .max(circuit.not_before_ms.unwrap_or_default()),
                    );
                    circuit.epoch = circuit.epoch.saturating_add(1);
                    circuit.last_transition = CircuitTransition::RecoveryAbort;
                }
            }
        }
        (circuit.snapshot(), counted)
    }
}

pub(super) fn failure_backoff_ms(failure_streak: u32) -> u64 {
    match failure_streak {
        0 | 1 => FIRST_TRANSIENT_PACING_MS,
        2 => SECOND_TRANSIENT_PACING_MS,
        streak => OPEN_BACKOFF_MS
            .saturating_mul(2_u64.saturating_pow(streak.saturating_sub(3).min(5)))
            .min(MAX_OPEN_BACKOFF_MS),
    }
}
