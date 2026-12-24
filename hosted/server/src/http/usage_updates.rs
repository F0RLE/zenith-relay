use super::{ResponseResult, StateData, error};
use axum::{
    http::StatusCode,
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_util::stream;
use sqlx::{
    PgPool,
    postgres::{PgListener, PgPoolOptions},
};
use std::{
    collections::HashMap,
    convert::Infallible,
    future::Future,
    sync::{Arc, Mutex, Once, Weak},
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until};

const CHANNEL: &str = "relay_usage_changed";
const SESSION_RECHECK: Duration = Duration::from_secs(25);
const SIGNAL_INTERVAL: Duration = Duration::from_millis(500);
const STREAMS: usize = 512;
const STREAMS_PER_SCOPE: usize = 8;

pub(crate) type UsageScope = [u8; 32];

pub(crate) struct UsageUpdates {
    pool: PgPool,
    start: Once,
    lifetime: watch::Sender<()>,
    audiences: Mutex<HashMap<Option<UsageScope>, watch::Sender<()>>>,
    slots: Arc<Semaphore>,
}

impl UsageUpdates {
    pub(crate) fn new(state: &StateData) -> Arc<Self> {
        Arc::new(Self {
            // A listener is not a request connection and never holds a transaction.
            pool: PgPoolOptions::new()
                .max_connections(1)
                .connect_lazy_with(state.pool.connect_options().as_ref().clone()),
            start: Once::new(),
            lifetime: watch::Sender::new(()),
            audiences: Mutex::default(),
            slots: Arc::new(Semaphore::new(STREAMS)),
        })
    }

    fn subscribe(self: &Arc<Self>, workspace: Option<UsageScope>) -> Option<Subscription> {
        let slot = self.slots.clone().try_acquire_owned().ok()?;
        let changes = {
            let mut audiences = zenith_relay_core::poison::mutex(&self.audiences);
            let channel = audiences
                .entry(workspace)
                .or_insert_with(|| watch::Sender::new(()));
            if channel.receiver_count() >= STREAMS_PER_SCOPE {
                return None;
            }
            channel.subscribe()
        };
        self.start.call_once(|| {
            let updates = Arc::downgrade(self);
            let pool = self.pool.clone();
            let mut closed = self.lifetime.subscribe();
            tokio::spawn(async move {
                tokio::select! {
                    _ = closed.wait_for(|_| false) => {}
                    _ = listen(&pool, &updates) => {}
                }
            });
        });
        Some(Subscription {
            changes,
            _membership: Membership {
                workspace,
                updates: Arc::downgrade(self),
                _slot: slot,
            },
        })
    }

    fn publish(&self, scope: Scope) {
        let audiences = zenith_relay_core::poison::mutex(&self.audiences);
        if let Some(owner) = audiences.get(&None) {
            owner.send_replace(());
        }
        match scope {
            Scope::Owner => {}
            Scope::Workspace(id) => {
                if let Some(changes) = audiences.get(&Some(id)) {
                    changes.send_replace(());
                }
            }
            Scope::Resync => {
                for (workspace, changes) in audiences.iter() {
                    if workspace.is_some() {
                        changes.send_replace(());
                    }
                }
            }
        }
    }

    pub(crate) fn response<F, Fut>(
        self: Arc<Self>,
        workspace: Option<UsageScope>,
        check: F,
    ) -> ResponseResult
    where
        F: Fn() -> Fut + Send + 'static,
        Fut: Future<Output = ResponseResult<()>> + Send,
    {
        let changes = self.subscribe(workspace).ok_or_else(|| {
            error(
                StatusCode::TOO_MANY_REQUESTS,
                "report_read_busy",
                "Too many live statistics connections.",
            )
        })?;
        let mut recheck = interval_at(Instant::now() + SESSION_RECHECK, SESSION_RECHECK);
        recheck.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let events = stream::unfold(
            (changes, check, recheck, false, false, Instant::now()),
            |(mut changes, check, mut recheck, ready, ended, next_signal)| async move {
                if ended {
                    return None;
                }
                let (event, ended, next_signal) = if !ready {
                    (
                        Event::default()
                            .retry(Duration::from_secs(5))
                            .comment("ready"),
                        false,
                        next_signal,
                    )
                } else {
                    loop {
                        tokio::select! {
                            biased;
                            _ = recheck.tick() => match check().await {
                                Ok(()) => {}
                                Err(e) if matches!(e.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) =>
                                    break (Event::default().event("signed-out").data("1"), true, next_signal),
                                Err(_) => return None,
                            },
                            changed = changes.after(next_signal) => {
                                changed.ok()?;
                                break (Event::default().event("usage").data("1"), false, Instant::now() + SIGNAL_INTERVAL);
                            }
                        }
                    }
                };
                Some((
                    Ok::<_, Infallible>(event),
                    (changes, check, recheck, true, ended, next_signal),
                ))
            },
        );
        Ok(Sse::new(events)
            .keep_alive(KeepAlive::default())
            .into_response())
    }
}

struct Subscription {
    // Drop the receiver before checking the count, even on simultaneous exits.
    changes: watch::Receiver<()>,
    _membership: Membership,
}

struct Membership {
    workspace: Option<UsageScope>,
    updates: Weak<UsageUpdates>,
    _slot: OwnedSemaphorePermit,
}

impl Subscription {
    async fn after(&mut self, not_before: Instant) -> Result<(), watch::error::RecvError> {
        sleep_until(not_before).await;
        self.changes.changed().await
    }
}

impl Drop for Membership {
    fn drop(&mut self) {
        if let Some(updates) = self.updates.upgrade() {
            let mut audiences = zenith_relay_core::poison::mutex(&updates.audiences);
            if audiences
                .get(&self.workspace)
                .is_some_and(|sender| sender.receiver_count() == 0)
            {
                audiences.remove(&self.workspace);
            }
        }
    }
}

enum Scope {
    Owner,
    Workspace(UsageScope),
    Resync,
}

async fn listen(pool: &PgPool, updates: &Weak<UsageUpdates>) {
    loop {
        async {
            let mut listener = PgListener::connect_with(pool).await?;
            listener.listen(CHANNEL).await?;
            if let Some(updates) = updates.upgrade() {
                updates.publish(Scope::Resync);
            }
            while let Some(event) = listener.try_recv().await? {
                let Some(updates) = updates.upgrade() else {
                    break;
                };
                let mut scope = [0; 32];
                if event.payload().is_empty() {
                    updates.publish(Scope::Owner);
                } else if hex::decode_to_slice(event.payload(), &mut scope).is_ok() {
                    updates.publish(Scope::Workspace(scope));
                }
            }
            Ok::<_, sqlx::Error>(())
        }
        .await
        .ok();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Arc<UsageUpdates> {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/fixture")
            .unwrap();
        let updates = Arc::new(UsageUpdates {
            pool,
            start: Once::new(),
            lifetime: watch::Sender::new(()),
            audiences: Mutex::default(),
            slots: Arc::new(Semaphore::new(STREAMS)),
        });
        updates.start.call_once(|| {}); // Inject events without opening PostgreSQL.
        updates
    }

    #[tokio::test]
    async fn usage_updates_are_scoped_and_coalesced() {
        let a = [1; 32];
        let b = [2; 32];
        let updates = fixture();
        let mut owner = updates.subscribe(None).unwrap();
        let mut customer = updates.subscribe(Some(a)).unwrap();
        let other = updates.subscribe(Some(b)).unwrap();
        let owner_read = &mut owner.changes;
        let customer_read = &mut customer.changes;
        let other_read = &other.changes;
        updates.publish(Scope::Owner);
        assert!(owner_read.has_changed().unwrap());
        assert!(!customer_read.has_changed().unwrap());
        updates.publish(Scope::Workspace(a));
        updates.publish(Scope::Workspace(a));
        owner_read.borrow_and_update();
        assert!(customer_read.has_changed().unwrap());
        customer_read.borrow_and_update();
        assert!(!customer_read.has_changed().unwrap());
        assert!(!other_read.has_changed().unwrap());
        updates.publish(Scope::Resync);
        assert!(owner_read.has_changed().unwrap());
        assert!(other_read.has_changed().unwrap());
    }

    #[tokio::test]
    async fn concurrent_tabs_cannot_exhaust_the_listener_or_leak_empty_audiences() {
        let updates = fixture();
        for scope in [None, Some([1; 32])] {
            let tabs: Vec<_> = (0..STREAMS_PER_SCOPE)
                .map(|_| updates.subscribe(scope).unwrap())
                .collect();
            assert!(updates.subscribe(scope).is_none());
            assert_eq!(updates.slots.available_permits(), STREAMS - tabs.len());
            let other = updates.subscribe(Some([2; 32])).unwrap();
            std::thread::scope(|threads| {
                let gate = std::sync::Arc::new(std::sync::Barrier::new(tabs.len()));
                for tab in tabs {
                    let gate = gate.clone();
                    threads.spawn(move || {
                        gate.wait();
                        drop(tab);
                    });
                }
            });
            assert_eq!(updates.audiences.lock().unwrap().len(), 1);
            drop(other);
            assert_eq!(updates.slots.available_permits(), STREAMS);
            assert!(updates.audiences.lock().unwrap().is_empty());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_thousand_workspaces_can_retry_after_stream_cancellation() {
        let updates = fixture();
        let mut opening = tokio::task::JoinSet::new();
        for id in 0..1_000_u32 {
            let mut scope = [0; 32];
            scope[..4].copy_from_slice(&id.to_le_bytes());
            let listener = updates.clone();
            opening
                .spawn(async move { (scope, listener.response(Some(scope), || async { Ok(()) })) });
        }
        let mut open = Vec::new();
        let mut retry = Vec::new();
        while let Some(result) = opening.join_next().await {
            let (scope, response) = result.unwrap();
            match response {
                Ok(stream) => open.push(stream),
                Err(e) => {
                    assert_eq!(e.status(), StatusCode::TOO_MANY_REQUESTS);
                    retry.push(scope);
                }
            }
        }
        assert_eq!(open.len(), STREAMS);
        assert_eq!(retry.len(), 1_000 - STREAMS);
        assert_eq!(updates.audiences.lock().unwrap().len(), STREAMS);
        updates.publish(Scope::Resync);
        open.truncate(STREAMS - retry.len());
        for scope in retry {
            let stream = updates
                .clone()
                .response(Some(scope), || async { Ok(()) })
                .unwrap();
            open.push(stream);
        }
        assert_eq!(updates.slots.available_permits(), 0);
        drop(open);
        assert_eq!(updates.slots.available_permits(), STREAMS);
        assert!(updates.audiences.lock().unwrap().is_empty());
    }
}
