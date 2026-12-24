//! A host prepares the next account graph while the old router is still
//! serving. Only a successful inventory save may publish it. No new
//! reservation may be taken against the private staging scheduler.
use super::*;
use crate::{CandidateScope, WireApi};

pub struct PreparedAccountRevision<'a> {
    draft: GatewayRuntime,
    previous: Option<&'a GatewayRuntime>,
    retained: BTreeSet<String>,
}

pub(crate) struct DetachedGraph {
    pub(crate) closed: Mutex<PoolScheduler>,
    owners: BTreeMap<String, u64>,
}

impl GatewayRuntime {
    /// `retained` contains exactly the execution grants whose connection and
    /// permission revisions are unchanged. Hosts serialize edits per pool.
    pub fn prepare_account_revision(
        previous: Option<&Self>,
        retained: BTreeSet<String>,
        accounts: Vec<RuntimeChatGptAccount>,
        keys: Vec<RuntimeMixedLocalKey>,
        auth: RuntimeChatGptAuth,
        mut options: GatewayRuntimeOptions,
        usage: UsageCallback,
    ) -> Result<PreparedAccountRevision<'_>> {
        if let Some(old) = previous {
            if !old.source_state.sources.is_empty() || old.is_retired() {
                return Err(Error::Validation("inactive account pool".into()));
            }
            options.continuation_state = Some(old.continuation_state.clone());
        }
        let draft = Self::build_from_sources(
            std::iter::empty(),
            AccountBuild {
                rows: accounts,
                auth: Some(auth),
                reuse: previous.map(|old| (old, &retained)),
            },
            keys,
            ReachabilityRequirement::AllowUnroutable,
            options,
            usage,
        )?;
        if retained.iter().any(|id| {
            !draft.account_state.executors.contains_key(id)
                || previous.is_none_or(|old| !old.account_state.executors.contains_key(id))
        }) {
            return Err(Error::Validation("unknown retained account".into()));
        }
        Ok(PreparedAccountRevision {
            draft,
            previous,
            retained,
        })
    }

    // An already reserved attempt may still need to resolve its transport
    // after publication. Check under the publication lock, never by ID alone.
    fn owns_registration(&self, scheduler: &PoolScheduler, candidate: &str) -> bool {
        self.detached.get().is_none_or(|old| {
            old.owners.get(candidate).copied()
                == Some(scheduler.candidate_permission_revision(candidate))
        })
    }

    pub(in crate::runtime) fn route_configured(
        &self,
        candidate: &str,
        model: &str,
        protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> bool {
        let scheduler = crate::poison::mutex(&self.scheduler);
        self.owns_registration(&scheduler, candidate)
            && scheduler
                .candidate(candidate)
                .is_some_and(|row| row.is_configured(model, protocols, scope))
    }

    /// A terminal response from an older graph may still bind its original
    /// grant. A same-ID re-add must not inherit a late completion.
    pub(in crate::runtime) fn bind_completed_owner(
        &self,
        key: String,
        candidate: &str,
        now_ms: u64,
    ) -> bool {
        let mut scheduler = crate::poison::mutex(&self.scheduler);
        if !self.owns_registration(&scheduler, candidate) {
            return false;
        }
        scheduler.bind_response_affinity(key, candidate, now_ms)
    }
}

impl PreparedAccountRevision<'_> {
    /// Publish under the host's writer lock, before handing out the new
    /// router. The scheduler, its leases and its wakeups keep their identity.
    pub fn publish(self) -> GatewayRuntime {
        let Self {
            mut draft,
            previous,
            retained,
        } = self;
        let Some(old) = previous else { return draft };
        // Match admission's queue -> scheduler order. No old waiter can join
        // the coordinator handoff after its router has been detached.
        let mut queue = crate::poison::mutex(&old.admission);
        let mut scheduler = crate::poison::mutex(&old.scheduler);
        if old.detached.get().is_some() || scheduler.is_retired() {
            // A second publisher must never expose an independent budget.
            draft.retire_for_replacement();
            return draft;
        }
        let mut closed = PoolScheduler::new();
        closed.retire_for_replacement();
        let owners = retained
            .iter()
            .filter_map(|id| {
                let revision = scheduler.candidate_permission_revision(id);
                (revision != 0).then(|| (id.clone(), revision))
            })
            .collect();
        let _ = old.detached.set(Box::new(DetachedGraph {
            closed: Mutex::new(closed),
            owners,
        }));
        for id in old.account_state.executors.keys() {
            if !retained.contains(id) {
                scheduler.remove(id);
            }
        }
        {
            let staged = draft.lock_scheduler();
            for candidate in staged.candidates() {
                if !retained.contains(&candidate.id)
                    || scheduler
                        .account_candidate_for_update(&candidate.id)
                        .is_none()
                {
                    scheduler.upsert(candidate.clone());
                }
            }
        }
        draft.scheduler = old.scheduler.clone();
        draft.admission = old.admission.clone();
        draft.candidate_availability = old.candidate_availability.clone();
        queue.detach_waiters(&old.candidate_availability);
        drop(scheduler);
        drop(queue);
        old.session_state.retired.notify_waiters();
        old.candidate_availability.notify_waiters();
        draft
    }
}
