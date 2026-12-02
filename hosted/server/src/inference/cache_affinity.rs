use std::{
    collections::{BTreeSet, HashMap},
    sync::Mutex,
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(5 * 60);
const CAPACITY: usize = 4096;

pub(super) type Key = [u8; 32];

#[derive(Clone, Copy)]
pub(super) struct Hint {
    pub key: Key,
    pub item: Uuid,
    pub epoch: i64,
}

#[derive(Default)]
pub(super) struct Affinity(Mutex<Entries>);

#[derive(Default)]
struct Entries {
    by_key: HashMap<Key, (Hint, Instant)>,
    by_age: BTreeSet<(Instant, Key)>,
}

impl Affinity {
    pub fn preferred(&self, key: Key, epoch: i64, now: Instant) -> Option<Uuid> {
        let entries = self.0.lock().ok()?;
        let (hint, observed) = entries.by_key.get(&key)?;
        (hint.epoch == epoch && now < *observed + TTL).then_some(hint.item)
    }

    pub fn completed(&self, hint: Hint, observed: Instant) {
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        if let Some((_, prior)) = entries.by_key.get(&hint.key).copied() {
            // Terminal persistence can finish out of order.
            if prior > observed {
                return;
            }
            entries.by_age.remove(&(prior, hint.key));
        }
        entries.by_key.insert(hint.key, (hint, observed));
        entries.by_age.insert((observed, hint.key));
        while entries.by_key.len() > CAPACITY {
            let (_, oldest) = entries.by_age.pop_first().unwrap();
            entries.by_key.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(n: usize) -> Hint {
        let mut key = [0; 32];
        key[..size_of::<usize>()].copy_from_slice(&n.to_be_bytes());
        Hint {
            key,
            item: Uuid::from_u128(n as u128),
            epoch: 1,
        }
    }

    #[test]
    fn ignores_old_epochs_and_expiry_and_keeps_newest_completion() {
        let store = Affinity::default();
        let start = Instant::now();
        let old = hint(1);
        let new = Hint {
            item: Uuid::from_u128(2),
            ..old
        };
        let later = start + Duration::from_secs(1);
        store.completed(new, later);
        store.completed(old, start);
        assert_eq!(store.preferred(new.key, 1, later), Some(new.item));
        assert_eq!(store.preferred(new.key, 2, later), None);
        assert_eq!(store.preferred(new.key, 1, later + TTL), None);
        assert_eq!(store.preferred(hint(2).key, 1, later), None);
    }

    #[test]
    fn evicts_oldest_at_capacity() {
        let store = Affinity::default();
        let now = Instant::now();
        for n in 0..CAPACITY {
            store.completed(hint(n), now);
        }
        let later = now + Duration::from_secs(1);
        store.completed(hint(CAPACITY), later);
        assert_eq!(store.preferred(hint(0).key, 1, later), None);
        let last = hint(CAPACITY);
        assert_eq!(store.preferred(last.key, 1, later), Some(last.item));
    }
}
