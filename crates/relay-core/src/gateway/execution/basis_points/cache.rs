use crate::gateway::CacheMemoryDiagnostics;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const IDLE_TTL: Duration = Duration::from_secs(10 * 60);
type CacheKey = [u8; 32];

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    entry_bytes: usize,
    bytes: usize,
}

/// Reconstructible tool data only. Each caller owns its budget and byte estimate.
pub(super) struct ToolCache<T> {
    entries: OnceLock<Mutex<Entries<T>>>,
    limits: Limits,
}

impl<T: Clone> ToolCache<T> {
    pub(super) const fn new(entries: usize, entry_bytes: usize, bytes: usize) -> Self {
        assert!(entries > 0 && entry_bytes <= bytes);
        Self {
            entries: OnceLock::new(),
            limits: Limits {
                entries,
                entry_bytes,
                bytes,
            },
        }
    }

    pub(super) fn get(&self, key: &CacheKey) -> Option<T> {
        crate::poison::mutex(self.entries.get()?)
            .get(key, Instant::now())
            .cloned()
    }

    /// Prefer the retained value if another request finished building it first.
    pub(super) fn remember(&self, key: CacheKey, value: T, bytes: usize) -> T {
        if bytes > self.limits.entry_bytes {
            return value;
        }
        let mut entries =
            crate::poison::mutex(self.entries.get_or_init(|| Mutex::new(Entries::new())));
        let now = Instant::now();
        if let Some(existing) = entries.get(&key, now) {
            return existing.clone();
        }
        let retired = entries.insert(key, value.clone(), bytes, now, self.limits);
        drop(entries);
        drop(retired);
        value
    }

    pub(super) fn release_expired(&self) {
        drop(self.try_with(|entries| entries.take_expired(Instant::now())));
    }

    pub(super) fn diagnostics(
        &self,
        key: &'static str,
        basis: &'static str,
    ) -> CacheMemoryDiagnostics {
        let usage = self.try_with(|entries| (entries.values.len(), entries.bytes));
        CacheMemoryDiagnostics {
            key,
            entries: usage.map(|(entries, _)| entries),
            bytes: usage.map(|(_, bytes)| bytes),
            limit_bytes: Some(self.limits.bytes),
            basis,
        }
    }

    // Neither housekeeping nor diagnostics initializes storage or waits for it.
    fn try_with<R: Default>(&self, operation: impl FnOnce(&mut Entries<T>) -> R) -> Option<R> {
        let Some(entries) = self.entries.get() else {
            return Some(R::default());
        };
        let mut entries = entries.try_lock().ok()?;
        Some(operation(&mut entries))
    }
}

struct Entries<T> {
    values: HashMap<CacheKey, Entry<T>>,
    bytes: usize,
}

struct Entry<T> {
    value: T,
    bytes: usize,
    last_used: Instant,
}

impl<T> Entry<T> {
    fn is_idle(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_used) >= IDLE_TTL
    }
}

impl<T> Entries<T> {
    fn new() -> Self {
        Self {
            values: HashMap::new(),
            bytes: 0,
        }
    }

    fn get(&mut self, key: &CacheKey, now: Instant) -> Option<&T> {
        let entry = self.values.get_mut(key)?;
        if entry.is_idle(now) {
            return None;
        }
        entry.last_used = now;
        Some(&entry.value)
    }

    fn take_expired(&mut self, now: Instant) -> Vec<T> {
        self.values
            .extract_if(|_, entry| entry.is_idle(now))
            .map(|(_, entry)| {
                self.bytes -= entry.bytes;
                entry.value
            })
            .collect()
    }

    fn insert(
        &mut self,
        key: CacheKey,
        value: T,
        bytes: usize,
        now: Instant,
        limits: Limits,
    ) -> Vec<T> {
        let mut retired = self.take_expired(now);
        while self.values.len() >= limits.entries || self.bytes > limits.bytes - bytes {
            let oldest = self
                .values
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key)
                .expect("cache exceeds its budget");
            let entry = self.values.remove(&oldest).expect("oldest cache entry");
            self.bytes -= entry.bytes;
            retired.push(entry.value);
        }
        self.bytes += bytes;
        let replaced = self.values.insert(
            key,
            Entry {
                value,
                bytes,
                last_used: now,
            },
        );
        debug_assert!(replaced.is_none(), "only cache misses are inserted");
        retired
    }
}

#[cfg(test)]
mod tests;
