use super::{DesktopState, LocalPoolStore, now_ms};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::AutomationRecords,
};
use std::sync::{Mutex, MutexGuard};
use zenith_relay_core::{
    accounts::AccountRecord,
    automations::{
        WakeAdapterPolicy, WakeAutomationState, WakeCompletion, WakeCoordinator, WakeDecision,
        WakeHistory, WakeOutcome, WakePermit, WakeQuotaObservation, WakeTask,
    },
    quota::QuotaTransition,
};

pub(in crate::local_pool) struct WakeTaskEdit {
    pub saved_task: Option<WakeTask>,
    pub cancel_pending_for: Option<String>,
}

impl DesktopState {
    #[cfg(test)]
    pub(crate) fn evaluate_wake_transition(
        &self,
        task: &WakeTask,
        account: &AccountRecord,
        transition: &QuotaTransition,
        policy: &WakeAdapterPolicy,
        now_ms: u64,
    ) -> Result<WakeDecision> {
        self.evaluate_wake_quota(task, account, account, transition, policy, now_ms)
    }

    pub(crate) fn evaluate_wake_quota(
        &self,
        task: &WakeTask,
        account: &AccountRecord,
        reader: &AccountRecord,
        transition: &QuotaTransition,
        policy: &WakeAdapterPolicy,
        now_ms: u64,
    ) -> Result<WakeDecision> {
        let decision = self.update_wake(|coordinator| {
            coordinator.evaluate_with_quota(
                task,
                account,
                WakeQuotaObservation {
                    reader_account_id: &reader.id,
                    window: reader.quota.window(transition.window_kind),
                    transition,
                    last_natural_use_at_ms: account.last_used_at_ms.max(reader.last_used_at_ms),
                },
                policy,
                now_ms,
            )
        })?;
        let notify = matches!(
            decision,
            WakeDecision::Scheduled(_) | WakeDecision::Skipped(WakeOutcome::SkippedAlreadyStarted)
        );
        if notify {
            self.wake_notify.notify_one();
        }
        Ok(decision)
    }

    pub(crate) fn claim_due_automatic_wakes(
        &self,
        now_ms: u64,
        max_claims: usize,
    ) -> Result<Vec<WakePermit>> {
        self.update_wake(|coordinator| coordinator.claim_due_automatic(now_ms, max_claims))
    }

    pub(crate) fn complete_wake(
        &self,
        permit: WakePermit,
        completion: WakeCompletion,
    ) -> Result<bool> {
        let completed = self.update_wake(|coordinator| coordinator.complete(permit, completion))?;
        if completed {
            self.wake_notify.notify_one();
        }
        Ok(completed)
    }

    pub(in crate::local_pool) fn record_automation_history(
        &self,
        events: impl FnOnce(&LocalPoolStore) -> Vec<WakeHistory>,
    ) -> Result<()> {
        let mut store = self.store()?;
        let events = events(&store);
        if events.is_empty() {
            return Ok(());
        }
        commit_wake_update(
            &mut store,
            &self.wake,
            |coordinator| {
                for event in events {
                    coordinator.push_history(event);
                }
            },
            |store, state| store.replace_wake_state(state, None),
        )
    }

    pub(crate) fn is_wake_permit_active(&self, permit: &WakePermit) -> Result<bool> {
        Ok(lock_wake(&self.wake)?.is_permit_active(permit))
    }

    pub(in crate::local_pool) fn edit_wake_tasks(
        &self,
        edit: impl FnOnce(&LocalPoolStore, &mut Vec<WakeTask>) -> Result<Option<WakeTaskEdit>>,
    ) -> Result<Option<WakeTaskEdit>> {
        let mut store = self.store()?;
        let mut tasks = store.automations().tasks.clone();
        let Some(edit) = edit(&store, &mut tasks)? else {
            return Ok(None);
        };
        let canceled = commit_wake_update(
            &mut store,
            &self.wake,
            |coordinator| {
                edit.cancel_pending_for
                    .as_deref()
                    .is_some_and(|id| coordinator.remove_pending_for_task(id, now_ms()) != 0)
            },
            |store, state| store.replace_wake_state(state, Some(tasks)),
        )?;
        drop(store);
        if canceled {
            self.wake_notify.notify_one();
        }
        Ok(Some(edit))
    }

    pub(crate) fn remove_pending_wakes_for_account(&self, account_id: &str) -> Result<usize> {
        let removed = self.update_wake(|coordinator| {
            coordinator.remove_pending_for_account(account_id, now_ms())
        })?;
        if removed > 0 {
            self.wake_notify.notify_one();
        }
        Ok(removed)
    }

    pub(crate) fn wake_snapshot(&self) -> Result<WakeCoordinator> {
        Ok(lock_wake(&self.wake)?.clone())
    }

    pub(crate) fn restore_wake(
        &self,
        previous_coordinator: WakeCoordinator,
        mut automations: AutomationRecords,
    ) -> Result<()> {
        let mut store = self.store()?;
        let mut coordinator = lock_wake(&self.wake)?;
        automations.state = previous_coordinator.state().clone();
        store.replace_automations(automations)?;
        *coordinator = previous_coordinator;
        drop(coordinator);
        drop(store);
        self.wake_notify.notify_one();
        Ok(())
    }

    pub(crate) fn next_automatic_wake_due(&self) -> Result<Option<u64>> {
        Ok(lock_wake(&self.wake)?.next_automatic_due())
    }

    pub(crate) async fn wait_for_wake(&self) {
        self.wake_notify.notified().await;
    }

    fn update_wake<T>(&self, update: impl FnOnce(&mut WakeCoordinator) -> T) -> Result<T> {
        let mut store = self.store()?;
        commit_wake_update(&mut store, &self.wake, update, |store, state| {
            store.replace_wake_state(state, None)
        })
    }
}

/// The caller holds the store lock. Publish the staged cycles only after the
/// store commits them with the rest of the change.
pub(in crate::local_pool) fn commit_wake_update<T>(
    store: &mut LocalPoolStore,
    wake: &Mutex<WakeCoordinator>,
    update: impl FnOnce(&mut WakeCoordinator) -> T,
    persist: impl FnOnce(&mut LocalPoolStore, &WakeAutomationState) -> Result<()>,
) -> Result<T> {
    let mut coordinator = lock_wake(wake)?;
    let mut next = coordinator.clone();
    let result = update(&mut next);
    persist(store, next.state())?;
    *coordinator = next;
    Ok(result)
}

fn lock_wake(wake: &Mutex<WakeCoordinator>) -> Result<MutexGuard<'_, WakeCoordinator>> {
    wake.lock()
        .map_err(|_| LocalPoolError::new(ErrorCode::Io, "wake coordinator lock poisoned"))
}

pub(super) fn wake_coordinator(automations: &AutomationRecords) -> Result<WakeCoordinator> {
    WakeCoordinator::from_state(automations.state.clone()).map_err(LocalPoolError::invalid_state)
}
