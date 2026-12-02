use super::admission::MAX_LOCAL_REQUESTS;
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};
use uuid::Uuid;
use zenith_relay_core::scheduler::PrincipalOrder;

const RECHECK: Duration = Duration::from_millis(250);
const MAX_WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct DispatchQueue {
    state: Mutex<State>,
    changed: Notify,
}

struct Entry {
    id: Uuid,
    space: Uuid,
    until: Instant,
    retry_at: Option<Instant>,
}

#[derive(Default)]
struct State {
    order: PrincipalOrder<Uuid>,
    rechecks: PrincipalOrder<Uuid>,
    waiters: VecDeque<Entry>,
    active: HashMap<Uuid, Uuid>,
    capacity_epoch: u64,
}

impl State {
    fn remove(&mut self, id: Uuid) -> bool {
        let Some(entry) = self
            .waiters
            .iter()
            .position(|entry| entry.id == id)
            .and_then(|index| self.waiters.remove(index))
        else {
            return false;
        };
        if self.active.get(&entry.space) == Some(&id) {
            self.active.remove(&entry.space);
        }
        if !self.waiters.iter().any(|other| other.space == entry.space) {
            self.order.remove(&entry.space);
            self.rechecks.remove(&entry.space);
        }
        true
    }
}

impl DispatchQueue {
    pub(super) fn register(&self, id: Uuid, space: Uuid) -> Option<Waiter<'_>> {
        {
            let mut state = self.state.lock().ok()?;
            if state.waiters.len() >= MAX_LOCAL_REQUESTS || state.waiters.iter().any(|e| e.id == id)
            {
                return None;
            }
            state.order.register(space);
            state.rechecks.register(space);
            state.waiters.push_back(Entry {
                id,
                space,
                until: Instant::now() + MAX_WAIT,
                retry_at: None,
            });
        }
        self.changed.notify_waiters();
        Some(Waiter { queue: self, id })
    }

    /// A local reconciliation closed a hold; let existing waiters recheck
    /// before they would otherwise wake on the bounded poll interval.
    pub(super) fn capacity_changed(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.capacity_epoch = state.capacity_epoch.wrapping_add(1);
            // Busy checks take turns but don't spend a future dispatch slot.
            state.rechecks = state.order.clone();
            for entry in &mut state.waiters {
                entry.retry_at = None;
            }
        }
        self.changed.notify_waiters();
    }

    fn remove(&self, id: Uuid) {
        if self.state.lock().is_ok_and(|mut state| state.remove(id)) {
            self.changed.notify_waiters();
        }
    }
}

pub(super) struct Waiter<'a> {
    queue: &'a DispatchQueue,
    id: Uuid,
}

impl Waiter<'_> {
    pub(super) async fn turn(&self) -> Option<Turn<'_>> {
        loop {
            let changed = self.queue.changed.notified();
            let wake = {
                let mut state = self.queue.state.lock().ok()?;
                let now = Instant::now();
                let entry = state.waiters.iter().find(|entry| entry.id == self.id)?;
                if entry.until <= now {
                    return None;
                }
                let wake = entry.retry_at.filter(|at| *at > now).unwrap_or(entry.until);
                if state.rechecks.next(|space| {
                    if state.active.contains_key(space) {
                        return None;
                    }
                    state.waiters.iter().find_map(|entry| {
                        (entry.space == *space
                            && now < entry.until
                            && entry.retry_at.is_none_or(|at| at <= now))
                        .then_some(entry.id)
                    })
                }) == Some(self.id)
                {
                    let space = entry.space;
                    state.rechecks.served(&space);
                    state.active.insert(space, self.id);
                    let turn = Turn {
                        queue: self.queue,
                        id: self.id,
                        space,
                        epoch: state.capacity_epoch,
                        parked: false,
                    };
                    drop(state);
                    self.queue.changed.notify_waiters();
                    return Some(turn);
                }
                wake.min(entry.until)
            };
            tokio::select! {
                _ = changed => {},
                _ = tokio::time::sleep_until(wake) => {},
            }
        }
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.queue.remove(self.id);
    }
}

/// One local selection turn per workspace. Only PostgreSQL grants permission to send.
pub(super) struct Turn<'a> {
    queue: &'a DispatchQueue,
    id: Uuid,
    space: Uuid,
    epoch: u64,
    parked: bool,
}

impl Turn<'_> {
    pub(super) fn claimed(&self) {
        if let Ok(mut state) = self.queue.state.lock()
            && state.active.get(&self.space) == Some(&self.id)
        {
            // A busy recheck parks the request without consuming its workspace's share.
            state.order.served(&self.space);
            state.rechecks.served(&self.space);
            state.remove(self.id);
            drop(state);
            self.queue.changed.notify_waiters();
        }
    }

    pub(super) fn park(mut self) {
        if let Ok(mut state) = self.queue.state.lock()
            && state.active.get(&self.space) == Some(&self.id)
        {
            state.active.remove(&self.space);
            if state.capacity_epoch == self.epoch
                && let Some(entry) = state.waiters.iter_mut().find(|entry| entry.id == self.id)
            {
                entry.retry_at = Some(Instant::now() + RECHECK);
            }
            self.parked = true;
            drop(state);
            self.queue.changed.notify_waiters();
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if !self.parked {
            self.queue.remove(self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_workspace_gets_one_turn_even_with_many_keys() {
        let q = DispatchQueue::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let [a1, a2, a3, b1, b2] = [(a, 11), (a, 12), (a, 13), (b, 21), (b, 22)]
            .map(|(space, id)| q.register(Uuid::from_u128(id), space).unwrap());
        for entry in [&a1, &b1, &a2, &b2, &a3] {
            let turn = tokio::time::timeout(Duration::from_secs(1), entry.turn())
                .await
                .unwrap()
                .unwrap();
            turn.claimed();
        }
        assert!(q.state.lock().unwrap().waiters.is_empty());
    }

    #[tokio::test]
    async fn different_workspaces_prepare_in_parallel_and_a_cancelled_turn_releases_its_place() {
        let q = DispatchQueue::default();
        let [a1, a2, b] = [(1, 11), (1, 12), (2, 21)].map(|(space, id)| {
            q.register(Uuid::from_u128(id), Uuid::from_u128(space))
                .unwrap()
        });
        let first = a1.turn().await.unwrap();
        let other = tokio::time::timeout(Duration::from_secs(1), b.turn())
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::ZERO, a2.turn())
                .await
                .is_err()
        );
        drop(first);
        let next = tokio::time::timeout(Duration::from_secs(1), a2.turn())
            .await
            .unwrap()
            .unwrap();
        next.claimed();
        other.claimed();
        let state = q.state.lock().unwrap();
        assert!(state.active.is_empty());
        assert!(state.waiters.is_empty());
    }

    #[tokio::test]
    async fn capacity_change_during_a_turn_does_not_park_it_and_drop_clears_it() {
        let q = DispatchQueue::default();
        let a = q.register(Uuid::from_u128(11), Uuid::from_u128(1)).unwrap();
        let b = q.register(Uuid::from_u128(21), Uuid::from_u128(2)).unwrap();
        let turn = a.turn().await.unwrap();
        q.capacity_changed();
        turn.park();
        {
            let state = q.state.lock().unwrap();
            assert!(state.waiters.front().unwrap().retry_at.is_none());
            assert!(state.active.is_empty());
        }
        drop(a.turn().await.unwrap());
        drop(b.turn().await.unwrap());
        assert!(q.state.lock().unwrap().waiters.is_empty());
    }

    #[tokio::test]
    async fn busy_rechecks_rotate_without_spending_a_dispatch_turn() {
        let q = DispatchQueue::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let first = q.register(Uuid::from_u128(11), a).unwrap();
        let other = q.register(Uuid::from_u128(21), b).unwrap();
        let second = q.register(Uuid::from_u128(12), a).unwrap();
        first.turn().await.unwrap().park();
        let turn = tokio::time::timeout(Duration::from_secs(1), other.turn())
            .await
            .unwrap()
            .unwrap();
        turn.park();
        second.turn().await.unwrap().park();
        // A retryable miss does not move A behind B once capacity reopens.
        q.capacity_changed();
        for entry in [&first, &other, &second] {
            let turn = tokio::time::timeout(Duration::from_secs(1), entry.turn())
                .await
                .unwrap()
                .unwrap();
            turn.claimed();
        }
    }
}
