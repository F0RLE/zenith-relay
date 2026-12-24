use super::*;

/// Give short overlapping turns a chance to reuse their completed session,
/// without making a long-running turn indefinitely block another request.
pub(super) const SESSION_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

/// A cold admission can otherwise erase the reason an unrelated chat lost
/// its lane before that chat returns. No socket, proof, or authority survives.
#[derive(Default)]
pub(super) struct LaneLosses(
    std::collections::VecDeque<(planner::Fingerprint, ConnectionResetReason, Instant)>,
);

impl LaneLosses {
    fn record(&mut self, key: planner::Fingerprint, reason: ConnectionResetReason) {
        if self.0.len() == MAX_SESSIONS * 2 {
            self.0.pop_front();
        }
        self.0.push_back((key, reason, Instant::now()));
    }

    fn take(&mut self, key: planner::Fingerprint) -> Option<ConnectionResetReason> {
        let index = self.0.iter().position(|entry| entry.0 == key)?;
        let (_, reason, at) = self.0.remove(index)?;
        (at.elapsed() < MAX_AGE).then_some(reason)
    }
}

/// Diagnostic evidence only, shared across graphs. A missing digest is
/// inconclusive: observations expire, are bounded and require diagnostics.
#[derive(Default)]
pub(in crate::runtime) struct SessionObservations(
    std::collections::VecDeque<(planner::Fingerprint, PriorSession, Instant)>,
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PriorSession {
    pub(super) generation: u64,
    pub(super) turn_parked: Option<bool>,
}

impl SessionObservations {
    pub(super) fn observe(
        &mut self,
        key: planner::Fingerprint,
        generation: u64,
    ) -> Option<PriorSession> {
        let now = Instant::now();
        while self
            .0
            .front()
            .is_some_and(|(_, _, at)| now.duration_since(*at) >= MAX_AGE)
        {
            self.0.pop_front();
        }
        let mut prior = None;
        if let Some(index) = self
            .0
            .iter()
            .position(|(candidate, _, _)| *candidate == key)
        {
            let previous = self.0[index].1;
            if previous.generation > generation {
                // A late preparation on a retired graph cannot replace newer evidence.
                return None;
            }
            prior = Some(previous);
            self.0.remove(index);
        } else if self.0.len() == MAX_SESSIONS * 4 {
            self.0.pop_front();
        }
        self.0.push_back((
            key,
            PriorSession {
                generation,
                turn_parked: None,
            },
            now,
        ));
        prior
    }
}

impl SocketStore {
    /// Snapshot only existing observations. Never delay publication for a
    /// preparing request, resume a socket or transfer its checkpoint.
    pub(in crate::runtime) fn observe_replacement(
        &self,
        observations: &std::sync::Mutex<SessionObservations>,
    ) {
        let Some(&(_, generation, _)) = self.published.get() else {
            return;
        };
        let (Ok(lanes), Ok(mut observations)) = (self.lanes.try_read(), observations.try_lock())
        else {
            return;
        };
        for (key, session, _) in &mut observations.0 {
            if session.generation != generation {
                continue;
            }
            session.turn_parked = match lanes.get(key) {
                None => Some(false),
                Some(lane) => lane.try_lock().ok().map(|lane| {
                    lane.idle
                        .as_ref()
                        .is_some_and(|socket| !socket.prewarm_only && socket.still_parked())
                }),
            };
        }
    }

    #[cfg(test)]
    pub(super) async fn acquire_or_isolate(
        &self,
        key: Option<planner::Fingerprint>,
    ) -> (OwnedMutexGuard<Lane>, u64) {
        self.acquire_for(key, BusyLane::Wait).await
    }

    pub(super) async fn acquire_for(
        &self,
        key: Option<planner::Fingerprint>,
        on_busy: BusyLane,
    ) -> (OwnedMutexGuard<Lane>, u64) {
        let Some(key) = key else {
            return (Self::isolated(ConnectionResetReason::MissingContext), 0);
        };
        let Some(lane) = self.lane(key) else {
            return (
                Self::isolated(ConnectionResetReason::SessionCapacityExceeded),
                0,
            );
        };
        if let Ok(owner) = Arc::clone(&lane).try_lock_owned() {
            return (owner, 0);
        }
        // A parallel extraction carries its own complete input. Never wait for,
        // borrow or replace a checkpoint being produced by another extraction.
        if on_busy == BusyLane::IsolateExtraction {
            return (Self::isolated(ConnectionResetReason::ParallelExtraction), 0);
        }
        let started = tokio::time::Instant::now();
        let owner = tokio::time::timeout(SESSION_WAIT_TIMEOUT, lane.lock_owned()).await;
        let waited_ms = started.elapsed().as_millis() as u64;
        (
            owner.unwrap_or_else(|_| Self::isolated(ConnectionResetReason::SessionWaitTimeout)),
            waited_ms,
        )
    }

    fn isolated(reason: ConnectionResetReason) -> OwnedMutexGuard<Lane> {
        let mut lane = Lane::new();
        lane.reset_reason = Some(reason);
        Arc::new(AsyncMutex::new(lane))
            .try_lock_owned()
            .expect("new lane")
    }

    fn lane(&self, key: planner::Fingerprint) -> Option<Arc<AsyncMutex<Lane>>> {
        // Warm requests pin only their own lane without taking an exclusive
        // map lock or checking every unrelated session.
        if let Some(lane) = crate::poison::read(&self.lanes)
            .get(&key)
            .filter(|lane| live_lane(lane))
            .cloned()
        {
            return Some(lane);
        }
        let mut lanes = crate::poison::write(&self.lanes);
        if let Some(lane) = lanes.get(&key).filter(|lane| live_lane(lane)) {
            return Some(Arc::clone(lane));
        }
        let mut losses = crate::poison::mutex(&self.losses);
        lanes.retain(|&id, lane| {
            if live_lane(lane) {
                return true;
            }
            losses.record(id, ConnectionResetReason::SessionExpired);
            false
        });
        if lanes.len() >= MAX_SESSIONS {
            // Owners and queued borrowers pin their lane, even between turns.
            // A failed send or stopped idle task has no socket to save. Only
            // evict a completed chat after disconnected and prewarm-only lanes.
            let victim = lanes
                .iter()
                .filter(|(_, lane)| Arc::strong_count(lane) == 1)
                .filter_map(|(key, lane)| {
                    let lane = lane.try_lock().ok()?;
                    let parked = lane.idle.as_ref().filter(|socket| socket.still_parked());
                    let rank = parked.map(|socket| !socket.prewarm_only);
                    Some((*key, (rank, lane.touched)))
                })
                .min_by_key(|(_, rank)| *rank)
                .map(|(key, _)| key)?;
            lanes.remove(&victim);
            losses.record(victim, ConnectionResetReason::SessionEvicted);
        }
        Some(Arc::clone(lanes.entry(key).or_insert_with(|| {
            let mut lane = Lane::new();
            if let Some(reason) = losses.take(key) {
                lane.reset_reason = Some(reason);
            }
            Arc::new(AsyncMutex::new(lane))
        })))
    }

    #[cfg(test)]
    pub(super) fn acquire(&self, key: planner::Fingerprint) -> Option<OwnedMutexGuard<Lane>> {
        self.lane(key)?.try_lock_owned().ok()
    }
}

fn live_lane(lane: &Arc<AsyncMutex<Lane>>) -> bool {
    // An owner or borrower pins the entry. A failed try_lock on the read
    // path can also mean another reader is checking expiry; recheck under
    // the write lock instead of reusing a possibly expired entry.
    Arc::strong_count(lane) > 1
        || lane
            .try_lock()
            .is_ok_and(|lane| lane.touched.elapsed() < IDLE_TTL)
}
