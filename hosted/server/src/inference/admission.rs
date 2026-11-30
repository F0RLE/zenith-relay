use super::TextDrain;
use crate::{config::WebSocketLimits, http::ReadBudget};
use std::{
    collections::{HashMap, hash_map::Entry},
    fmt::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

pub(super) const MAX_LOCAL_REQUESTS: usize = 32;
const MAX_WORKSPACE_REQUESTS: usize = 20;
pub(super) const BRIDGE_HISTORY_BYTES: usize = 128 * 1024 * 1024;
const QUEUED_UPGRADES: usize = 32;

#[derive(Clone)]
pub(super) struct Capacity {
    active: Arc<Mutex<Active>>,
    per_worker: usize,
    per_workspace: usize,
    drain: Option<TextDrain>,
}

#[derive(Default)]
struct Active {
    total: usize,
    workspaces: HashMap<Uuid, usize>,
}

impl Default for Capacity {
    fn default() -> Self {
        Self::new(MAX_LOCAL_REQUESTS, MAX_WORKSPACE_REQUESTS)
    }
}

impl Capacity {
    fn new(per_worker: usize, per_workspace: usize) -> Self {
        Self {
            active: Default::default(),
            per_worker,
            per_workspace,
            drain: None,
        }
    }

    pub(super) fn requests(drain: TextDrain) -> Self {
        Self {
            drain: Some(drain),
            ..Self::default()
        }
    }

    pub(super) fn full(&self) -> bool {
        self.active
            .lock()
            .map_or(true, |a| a.total >= self.per_worker)
    }

    pub(super) fn try_enter(&self, workspace: Uuid) -> Option<Permit> {
        let mut active = self.active.lock().ok()?;
        if active.total >= self.per_worker
            || active.workspaces.get(&workspace).copied().unwrap_or(0) >= self.per_workspace
        {
            return None;
        }
        *active.workspaces.entry(workspace).or_default() += 1;
        active.total += 1;
        Some(Permit {
            active: self.active.clone(),
            workspace,
            _drain: self.drain.as_ref().map(TextDrain::track),
        })
    }
}

/// Releases admission when the owning turn or connection ends.
pub(super) struct Permit {
    active: Arc<Mutex<Active>>,
    workspace: Uuid,
    _drain: Option<watch::Receiver<bool>>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock()
            && let Entry::Occupied(mut entry) = active.workspaces.entry(self.workspace)
        {
            *entry.get_mut() -= 1;
            if *entry.get() == 0 {
                entry.remove();
            }
            active.total -= 1;
        }
    }
}

pub(crate) struct SocketBudget {
    pub(super) connections: Capacity,
    pub(super) auth: ReadBudget,
    pub(super) bridge: Arc<Semaphore>,
    turns: Capacity,
    upgrade_busy: AtomicU64,
}

impl SocketBudget {
    pub(super) fn new(limits: WebSocketLimits, turns: Capacity, db_connections: u32) -> Self {
        Self {
            connections: Capacity::new(limits.per_worker, limits.per_workspace),
            // Leave authentication of new turns out of the reconnect queue.
            auth: ReadBudget::bounded((db_connections / 4).clamp(1, 8) as usize, QUEUED_UPGRADES),
            bridge: Arc::new(Semaphore::new(BRIDGE_HISTORY_BYTES)),
            turns,
            upgrade_busy: AtomicU64::new(0),
        }
    }

    pub(super) fn record_busy(&self) {
        self.upgrade_busy.fetch_add(1, Relaxed);
    }

    pub(crate) fn write_metrics(&self, output: &mut String) {
        let mut sample = |name, kind, value| {
            writeln!(output, "# TYPE {name} {kind}\n{name} {value}").unwrap();
        };
        if let Ok(active) = self.connections.active.lock() {
            sample(
                "relay_hosted_websocket_connections",
                "gauge",
                active.total as u64,
            );
        }
        sample(
            "relay_hosted_websocket_connection_limit",
            "gauge",
            self.connections.per_worker as u64,
        );
        sample(
            "relay_hosted_websocket_upgrade_busy_total",
            "counter",
            self.upgrade_busy.load(Relaxed),
        );
        sample(
            "relay_hosted_websocket_bridge_history_bytes",
            "gauge",
            (BRIDGE_HISTORY_BYTES - self.bridge.available_permits()) as u64,
        );
        if let Ok(active) = self.turns.active.lock() {
            sample(
                "relay_hosted_text_requests_active",
                "gauge",
                active.total as u64,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_empty(cap: &Capacity) {
        let state = cap.active.lock().unwrap();
        assert_eq!(state.total, 0);
        assert!(state.workspaces.is_empty());
    }

    #[test]
    fn workspace_ceiling_leaves_global_room_and_drop_reclaims_it() {
        let cap = Capacity::default();
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let mut first: Vec<_> = (0..MAX_WORKSPACE_REQUESTS)
            .map(|_| cap.try_enter(a).unwrap())
            .collect();
        assert!(cap.try_enter(a).is_none());
        let second: Vec<_> = (MAX_WORKSPACE_REQUESTS..MAX_LOCAL_REQUESTS)
            .map(|_| cap.try_enter(b).unwrap())
            .collect();
        assert!(cap.try_enter(c).is_none());
        drop(first.pop());
        let replacement = cap.try_enter(c).unwrap();
        assert!(cap.try_enter(a).is_none());
        drop((first, second, replacement));
        assert_empty(&cap);
    }

    #[tokio::test]
    async fn cancelling_a_task_releases_its_permit() {
        let cap = Capacity::default();
        let workspace = Uuid::from_u128(1);
        let permit = cap.try_enter(workspace).unwrap();
        let job = tokio::spawn(async move {
            let _permit = permit;
            std::future::pending::<()>().await;
        });
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
        assert_empty(&cap);
    }

    #[tokio::test]
    async fn drain_waits_for_a_detached_admission() {
        let drain = TextDrain::default();
        let cap = Capacity::requests(drain.clone());
        let admitted = cap.try_enter(Uuid::from_u128(1)).unwrap();
        drain.begin();
        assert!(drain.upgrade().is_none());
        assert!(
            tokio::time::timeout(std::time::Duration::ZERO, drain.wait())
                .await
                .is_err()
        );
        drop(admitted);
        tokio::time::timeout(std::time::Duration::ZERO, drain.wait())
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn thousand_simultaneous_admissions_share_the_process_and_workspace_limits() {
        let cap = Arc::new(Capacity::default());
        for shared in [true, false] {
            let start = Arc::new(tokio::sync::Barrier::new(1_001));
            let mut jobs = tokio::task::JoinSet::new();
            for n in 1..=1_000 {
                let (start, cap) = (start.clone(), cap.clone());
                jobs.spawn(async move {
                    start.wait().await;
                    cap.try_enter(Uuid::from_u128(if shared { 1 } else { n }))
                });
            }
            start.wait().await;
            let mut held = Vec::new();
            while let Some(result) = jobs.join_next().await {
                held.extend(result.unwrap());
            }
            assert_eq!(
                held.len(),
                if shared {
                    MAX_WORKSPACE_REQUESTS
                } else {
                    MAX_LOCAL_REQUESTS
                }
            );
            drop(held);
            assert_empty(&cap);
        }
    }
}
