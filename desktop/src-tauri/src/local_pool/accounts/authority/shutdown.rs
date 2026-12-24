use crate::diagnostics::{hash_identifier, record_error, record_operation};
use std::{
    collections::BTreeMap,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use zenith_relay_core::{
    accounts::{PrepareStatus, RenewalGuard, RenewalMonitor, RenewalOrigin, RenewalStage},
    poison::mutex,
};

// One OAuth HTTP timeout plus a short allowance for the local commit.
const EXIT_BUDGET: Duration = Duration::from_secs(22);

#[derive(Default)]
pub(crate) struct RenewalShutdown {
    state: Mutex<State>,
    idle: Condvar,
}

#[derive(Default)]
struct State {
    closing: Option<Instant>,
    finished: bool,
    sequence: u64,
    active: BTreeMap<u64, Pending>,
}

#[derive(Clone)]
struct Pending {
    account: String,
    generation: u64,
    stage: RenewalStage,
    origin: Option<RenewalOrigin>,
    detached: bool,
    outcome: Option<&'static str>,
    started: Instant,
}

impl Pending {
    fn details(&self) -> [(&'static str, String); 7] {
        let stage = match self.stage {
            RenewalStage::Exchange => "exchange",
            RenewalStage::VerifyingSavedReply => "verifying_saved_reply",
            RenewalStage::Persisting => "persisting",
            RenewalStage::Settled => "settled",
        };
        let origin = match self.origin {
            Some(RenewalOrigin::Gateway) => "gateway",
            Some(RenewalOrigin::Management) => "management",
            None => "unreported",
        };
        [
            ("account", self.account.clone()),
            ("generation", self.generation.to_string()),
            ("stage", stage.into()),
            ("origin", origin.into()),
            ("detached", self.detached.to_string()),
            ("outcome", self.outcome.unwrap_or("unobserved").into()),
            ("elapsed_ms", self.started.elapsed().as_millis().to_string()),
        ]
    }
}

struct Guard {
    owner: Arc<RenewalShutdown>,
    id: u64,
}

impl RenewalMonitor for RenewalShutdown {
    fn start(self: Arc<Self>, account_id: &str, generation: u64) -> Option<Box<dyn RenewalGuard>> {
        let mut state = mutex(&self.state);
        if state.closing.is_some() {
            return None;
        }
        state.sequence += 1;
        let id = state.sequence;
        state.active.insert(
            id,
            Pending {
                account: hash_identifier(account_id),
                generation,
                stage: RenewalStage::Exchange,
                origin: None,
                detached: false,
                outcome: None,
                started: Instant::now(),
            },
        );
        drop(state);
        Some(Box::new(Guard { owner: self, id }))
    }
}

impl RenewalGuard for Guard {
    fn origin(&mut self, origin: RenewalOrigin) {
        if let Some(pending) = mutex(&self.owner.state).active.get_mut(&self.id) {
            pending.origin = Some(origin);
        }
    }

    fn detached(&mut self) {
        let details = {
            let mut state = mutex(&self.owner.state);
            let Some(pending) = state.active.get_mut(&self.id) else {
                return;
            };
            pending.detached = true;
            pending.details()
        };
        record_operation("renewal-lifecycle", "caller_dropped", &details);
    }

    fn stage(&mut self, stage: RenewalStage) {
        if let Some(pending) = mutex(&self.owner.state).active.get_mut(&self.id) {
            pending.stage = stage;
        }
    }

    fn settled(&mut self, status: Option<PrepareStatus>) {
        if let Some(pending) = mutex(&self.owner.state).active.get_mut(&self.id) {
            pending.stage = RenewalStage::Settled;
            pending.outcome = Some(match status {
                Some(PrepareStatus::Refreshed) => "refreshed",
                Some(PrepareStatus::Ready) => "ready",
                None => "failed",
            });
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut state = mutex(&self.owner.state);
        if !state.finished
            && let Some(pending) = state.active.get(&self.id)
            && (pending.stage != RenewalStage::Settled || pending.detached)
        {
            // Keep the exit waiter alive until the interruption is recorded,
            // but never hold the admission lock over diagnostic file I/O.
            let settled = pending.stage == RenewalStage::Settled;
            let details = pending.details();
            drop(state);
            if settled {
                record_operation("renewal-lifecycle", "detached_settled", &details);
            } else {
                record_error(
                    "renewal-lifecycle",
                    Some("renewal_interrupted"),
                    "renewal task ended before settlement",
                    &details,
                );
            }
            state = mutex(&self.owner.state);
        }
        state.active.remove(&self.id);
        if state.closing.is_some() && state.active.is_empty() {
            self.owner.idle.notify_all();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExitAction {
    Proceed,
    Wait,
    AlreadyWaiting,
}

impl RenewalShutdown {
    /// The same lock gates the last pre-send check. A queued exchange cannot
    /// create a checkpoint after exit observes an empty set.
    pub(crate) fn request_exit(&self) -> ExitAction {
        let mut state = mutex(&self.state);
        if state.finished {
            return ExitAction::Proceed;
        }
        if state.closing.is_some() {
            return ExitAction::AlreadyWaiting;
        }
        state.closing = Some(Instant::now());
        if state.active.is_empty() {
            state.finished = true;
            return ExitAction::Proceed;
        }
        ExitAction::Wait
    }

    pub(crate) fn wait_for_exit(&self) -> bool {
        self.wait(EXIT_BUDGET)
    }

    // A native exit can race the worker for a prior preventable exit. Both
    // observe one deadline; only one publishes the result and resumes exit.
    pub(super) fn wait(&self, budget: Duration) -> bool {
        let state = mutex(&self.state);
        let Some(start) = state.closing.filter(|_| !state.finished) else {
            return false;
        };
        let initial: Vec<_> = state.active.values().cloned().collect();
        drop(state);
        for pending in initial {
            record_operation("renewal-lifecycle", "exit_wait", &pending.details());
        }
        let (mut state, _) = self
            .idle
            .wait_timeout_while(
                mutex(&self.state),
                budget.saturating_sub(start.elapsed()),
                |state| !state.finished && !state.active.is_empty(),
            )
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.finished {
            return false;
        }
        state.finished = true;
        self.idle.notify_all();
        let remaining: Vec<_> = state.active.values().cloned().collect();
        drop(state);
        if remaining.is_empty() {
            record_operation(
                "renewal-lifecycle",
                "exit_drained",
                &[("wait_ms", start.elapsed().as_millis().to_string())],
            );
        }
        for pending in remaining {
            record_error(
                "renewal-lifecycle",
                Some("renewal_exit_timeout"),
                "renewal still active at exit deadline",
                &pending.details(),
            );
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_closes_admission_permanently_and_finishes_only_once() {
        let gate = Arc::new(RenewalShutdown::default());
        let mut pending = gate.clone().start("private-synthetic-identity", 3).unwrap();
        pending.stage(RenewalStage::VerifyingSavedReply);
        assert_eq!(gate.request_exit(), ExitAction::Wait);
        assert!(gate.clone().start("second", 5).is_none());
        let details = mutex(&gate.state).active[&1].details();
        assert_eq!(details[0].1, hash_identifier("private-synthetic-identity"));
        assert_eq!(details[1].1, "3");
        assert_eq!(details[2].1, "verifying_saved_reply");
        assert!(gate.wait(Duration::ZERO));
        assert!(!gate.wait_for_exit());
        assert_eq!(gate.request_exit(), ExitAction::Proceed);
        drop(pending);
        assert!(gate.start("later", 4).is_none());
    }

    #[test]
    fn shutdown_observes_all_guards_even_if_they_finish_before_the_waiter_starts() {
        let gate = Arc::new(RenewalShutdown::default());
        let mut first = gate.clone().start("one", 1).unwrap();
        let mut second = gate.clone().start("two", 2).unwrap();
        assert_eq!(gate.request_exit(), ExitAction::Wait);
        first.stage(RenewalStage::Settled);
        drop(first);
        assert_eq!(mutex(&gate.state).active.len(), 1);
        assert_eq!(gate.request_exit(), ExitAction::AlreadyWaiting);
        second.stage(RenewalStage::Settled);
        drop(second);
        assert!(gate.wait(Duration::ZERO));
        assert_eq!(gate.request_exit(), ExitAction::Proceed);
        assert!(mutex(&gate.state).active.is_empty());
    }
}
