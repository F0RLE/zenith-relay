use super::contracts::{
    AdapterContinuationState, AdapterError, AdapterResult, NativeResponsesReplayState,
};
use crate::usage::NativeReplayMiss;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};

mod pressure;

const DEFAULT_MAX_ENTRIES: usize = 64;
const DEFAULT_MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;

type ReplayKey = (String, String);

// Diagnostic only. Never retain another copy of an ID or history, and never
// use these observations to restore a response or authorize a different owner.
#[derive(Debug)]
struct ReplayLoss {
    digest: [u8; 32],
    reason: NativeReplayMiss,
    at: u64,
}

impl ReplayLoss {
    fn digest(key: &str, id: &str, candidate: &str) -> [u8; 32] {
        crate::json_fingerprint::sha256(&(key, id, candidate)).expect("strings serialize")
    }

    fn record(
        losses: &mut Option<VecDeque<Self>>,
        key: &str,
        id: &str,
        candidate: &str,
        reason: NativeReplayMiss,
        at: u64,
    ) {
        let Some(losses) = losses else { return };
        if losses.len() == 2 * DEFAULT_MAX_ENTRIES {
            losses.pop_front();
        }
        losses.push_back(Self {
            digest: Self::digest(key, id, candidate),
            reason,
            at,
        });
    }
}

fn measure<T: Serialize>(state: T, limit: usize) -> Option<(T, usize)> {
    let bytes = crate::json_size::serialized_len(&state, limit)?;
    Some((state, bytes))
}

macro_rules! bounded_store_constructors {
    ($store:ident, $track_losses:literal) => {
        impl $store {
            pub(crate) fn memory_usage(&self) -> (usize, usize, usize) {
                (
                    self.store.entries.len(),
                    self.store.total_bytes,
                    self.store.max_total_bytes,
                )
            }

            pub const fn new(max_entries: usize, ttl_ms: u64) -> Self {
                Self::with_limits(
                    max_entries,
                    ttl_ms,
                    DEFAULT_MAX_ENTRY_BYTES,
                    max_entries.saturating_mul(DEFAULT_MAX_ENTRY_BYTES),
                )
            }

            pub const fn with_limits(
                max_entries: usize,
                ttl_ms: u64,
                max_entry_bytes: usize,
                max_total_bytes: usize,
            ) -> Self {
                Self {
                    store: bounded_state_store(
                        max_entries,
                        ttl_ms,
                        max_entry_bytes,
                        max_total_bytes,
                        $track_losses,
                    ),
                }
            }
        }
    };
}

#[derive(Clone, Debug)]
struct StoredState<T> {
    state: T,
    candidate_id: String,
    observed_at_ms: u64,
    last_used_ms: u64,
    size_bytes: usize,
    superseded: bool,
}

/// Shared bounded state implementation for protocol continuations. The wrapper
/// types below preserve their distinct public failure semantics.
#[derive(Debug)]
struct BoundedStateStore<T> {
    entries: BTreeMap<ReplayKey, StoredState<T>>,
    max_entries: usize,
    ttl_ms: u64,
    max_entry_bytes: usize,
    max_total_bytes: usize,
    total_bytes: usize,
    losses: Option<VecDeque<ReplayLoss>>,
}

const fn bounded_state_store<T>(
    max_entries: usize,
    ttl_ms: u64,
    max_entry_bytes: usize,
    max_total_bytes: usize,
    track_losses: bool,
) -> BoundedStateStore<T> {
    BoundedStateStore {
        entries: BTreeMap::new(),
        max_entries,
        ttl_ms,
        max_entry_bytes,
        max_total_bytes,
        total_bytes: 0,
        losses: if track_losses {
            Some(VecDeque::new())
        } else {
            None
        },
    }
}

impl<T> BoundedStateStore<T> {
    fn entry_limit(&self) -> usize {
        self.max_entry_bytes.min(self.max_total_bytes)
    }

    fn get(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        now_ms: u64,
    ) -> Option<&mut StoredState<T>> {
        self.prune(now_ms);
        self.entries
            .get_mut(&(local_key_id.to_string(), response_id.to_string()))
    }

    /// On admission, report live heads evicted specifically by the byte limit.
    fn insert(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        measured: Option<(T, usize)>,
        now_ms: u64,
        is_predecessor: impl Fn(&T, &T) -> bool,
    ) -> Option<u32> {
        self.prune(now_ms);
        let Some((state, size_bytes)) = measured else {
            ReplayLoss::record(
                &mut self.losses,
                local_key_id,
                response_id,
                candidate_id,
                NativeReplayMiss::Oversized,
                now_ms,
            );
            return None;
        };
        if self.max_entries == 0 || size_bytes > self.entry_limit() {
            return None;
        }
        let key = (local_key_id.to_string(), response_id.to_string());
        if let Some(existing) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(existing.size_bytes);
        }
        // A busy chat must not evict another chat's latest response while
        // older snapshots of its own complete history still occupy the store.
        // This changes eviction priority only, never replay lookup/ownership.
        for ((stored_key, _), stored) in &mut self.entries {
            if !stored.superseded
                && stored_key == local_key_id
                && stored.candidate_id == candidate_id
                && is_predecessor(&stored.state, &state)
            {
                stored.superseded = true;
            }
        }
        let mut byte_evictions = 0u32;
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(size_bytes) > self.max_total_bytes
        {
            if self.evict_oldest(now_ms)? == NativeReplayMiss::ByteBudget {
                byte_evictions = byte_evictions.saturating_add(1);
            }
        }
        self.entries.insert(
            key,
            StoredState {
                state,
                candidate_id: candidate_id.to_string(),
                observed_at_ms: now_ms,
                last_used_ms: now_ms,
                size_bytes,
                superseded: false,
            },
        );
        self.total_bytes = self.total_bytes.saturating_add(size_bytes);
        Some(byte_evictions)
    }

    fn prune(&mut self, now_ms: u64) {
        let mut removed_bytes = 0_usize;
        self.entries.retain(|(key, id), stored_state| {
            let retained = now_ms.saturating_sub(stored_state.observed_at_ms) <= self.ttl_ms;
            if !retained {
                ReplayLoss::record(
                    &mut self.losses,
                    key,
                    id,
                    &stored_state.candidate_id,
                    NativeReplayMiss::Expired,
                    now_ms,
                );
                removed_bytes = removed_bytes.saturating_add(stored_state.size_bytes);
            }
            retained
        });
        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
    }

    fn evict_oldest(&mut self, now_ms: u64) -> Option<NativeReplayMiss> {
        let key = self
            .entries
            .iter()
            .min_by_key(|(_, state)| (!state.superseded, state.last_used_ms, state.observed_at_ms))
            .map(|(key, _)| key.clone())?;
        let at_capacity = self.entries.len() >= self.max_entries;
        let stored_state = self.entries.remove(&key)?;
        let reason = if stored_state.superseded {
            NativeReplayMiss::Superseded
        } else if at_capacity {
            NativeReplayMiss::EntryCapacity
        } else {
            NativeReplayMiss::ByteBudget
        };
        ReplayLoss::record(
            &mut self.losses,
            &key.0,
            &key.1,
            &stored_state.candidate_id,
            reason,
            now_ms,
        );
        self.total_bytes = self.total_bytes.saturating_sub(stored_state.size_bytes);
        Some(reason)
    }
}

/// Bounded, in-memory state for bridge continuations. Losing this state during
/// a restart is surfaced as a clear continuation error instead of silently
/// sending a context-free tool output upstream.
#[derive(Debug)]
pub struct AdapterContinuationStore {
    store: BoundedStateStore<AdapterContinuationState>,
}

impl Default for AdapterContinuationStore {
    fn default() -> Self {
        Self::with_limits(
            DEFAULT_MAX_ENTRIES,
            60 * 60 * 1_000,
            DEFAULT_MAX_ENTRY_BYTES,
            DEFAULT_MAX_TOTAL_BYTES,
        )
    }
}

bounded_store_constructors!(AdapterContinuationStore, false);

impl AdapterContinuationStore {
    pub fn get(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        now_ms: u64,
    ) -> AdapterResult<AdapterContinuationState> {
        let stored = self.lookup(local_key_id, response_id, now_ms)?;
        if stored.candidate_id != candidate_id {
            return Err(AdapterError::mismatch(
                crate::usage::ContinuationMismatch::BridgeCandidate,
            ));
        }
        Ok(stored.state.clone())
    }

    /// Selection can pin a candidate without cloning private history for
    /// every supplier. Preparation still checks the owner again via `get`.
    pub(crate) fn candidate_for(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        now_ms: u64,
    ) -> AdapterResult<&str> {
        Ok(&self.lookup(local_key_id, response_id, now_ms)?.candidate_id)
    }

    fn lookup(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        now_ms: u64,
    ) -> AdapterResult<&StoredState<AdapterContinuationState>> {
        self.store.prune(now_ms);
        let stored_bridge_state = if let Some(stored) = self
            .store
            .entries
            .get(&(local_key_id.to_owned(), response_id.to_owned()))
        {
            stored
        } else {
            // A full-history Responses client may omit the response ID. Keep
            // one bounded snapshot and find its portable-history alias.
            let mut matches = self.store.entries.iter().filter(|((key, _), stored)| {
                key == local_key_id && stored.state.history_key() == Some(response_id)
            });
            let (_, first) = matches
                .next()
                .ok_or_else(AdapterError::continuation_missing)?;
            if matches.any(|(_, other)| {
                other.candidate_id != first.candidate_id || other.state != first.state
            }) {
                return Err(AdapterError::mismatch(
                    crate::usage::ContinuationMismatch::AmbiguousHistory,
                ));
            }
            first
        };
        Ok(stored_bridge_state)
    }

    pub fn insert(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        bridge_state: AdapterContinuationState,
        now_ms: u64,
    ) {
        let _ = self.insert_if_stored(
            local_key_id,
            response_id,
            candidate_id,
            bridge_state,
            now_ms,
        );
    }

    pub(crate) fn insert_if_stored(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        bridge_state: AdapterContinuationState,
        now_ms: u64,
    ) -> bool {
        if self
            .store
            .get(local_key_id, response_id, now_ms)
            .is_some_and(|stored| {
                stored.candidate_id != candidate_id || stored.state != bridge_state
            })
        {
            return false;
        }
        self.store
            .insert(
                local_key_id,
                response_id,
                candidate_id,
                measure(bridge_state, self.store.entry_limit()),
                now_ms,
                |_, _| false,
            )
            .is_some()
    }
}

/// Bounded, in-memory state for native Responses HTTP replay. It is never
/// serialized into request logs, diagnostics, or the persisted local store.
#[derive(Debug)]
pub struct NativeResponsesReplayStore {
    store: BoundedStateStore<NativeResponsesReplayState>,
}

impl Default for NativeResponsesReplayStore {
    fn default() -> Self {
        Self::with_limits(
            DEFAULT_MAX_ENTRIES,
            60 * 60 * 1_000,
            // A native replay contains the complete conversation, not just
            // one response. Let a long active chat use the existing total
            // budget rather than silently losing it at the adapter entry cap.
            DEFAULT_MAX_TOTAL_BYTES,
            DEFAULT_MAX_TOTAL_BYTES,
        )
    }
}

bounded_store_constructors!(NativeResponsesReplayStore, true);

impl NativeResponsesReplayStore {
    fn missing_reason(
        &self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        now_ms: u64,
    ) -> NativeReplayMiss {
        let digest = ReplayLoss::digest(local_key_id, response_id, candidate_id);
        self.store
            .losses
            .iter()
            .flatten()
            .rev()
            .find(|loss| {
                loss.digest == digest && now_ms.saturating_sub(loss.at) <= self.store.ttl_ms
            })
            .map_or(NativeReplayMiss::Unobserved, |loss| loss.reason)
    }

    fn measure(
        mut state: NativeResponsesReplayState,
        limit: usize,
    ) -> Option<(NativeResponsesReplayState, usize)> {
        let bytes = state.retained_bytes(limit)?;
        Some((state, bytes))
    }

    /// Size a complete conversation without blocking unrelated replay readers.
    /// Recheck the current budget under the lock before retiring any predecessor.
    pub(crate) fn insert_shared(
        shared: &std::sync::Mutex<Self>,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        replay_state: NativeResponsesReplayState,
        now_ms: u64,
    ) -> Option<crate::usage::NativeReplayPressure> {
        let plan =
            crate::poison::mutex(shared).plan(local_key_id, response_id, candidate_id, now_ms);
        let prepared = plan.prepare(replay_state);
        prepared.commit(&mut crate::poison::mutex(shared).store)
    }

    pub fn get(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        now_ms: u64,
    ) -> Option<NativeResponsesReplayState> {
        self.store
            .get(local_key_id, response_id, now_ms)
            .filter(|stored_replay| stored_replay.candidate_id == candidate_id)
            .map(|stored_replay| stored_replay.state.clone())
    }

    pub(crate) fn for_turn(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
    ) -> AdapterResult<NativeResponsesReplayState> {
        let Some(stored) = self
            .store
            .get(local_key_id, response_id, now_ms)
            .filter(|stored| stored.candidate_id == candidate_id)
        else {
            return Err(AdapterError::replay_missing(self.missing_reason(
                local_key_id,
                response_id,
                candidate_id,
                now_ms,
            )));
        };
        // Prefer a parent in use over an untouched head. Never extend TTL,
        // change ownership, or make a superseded snapshot outrank a head.
        if stored.state.model().eq_ignore_ascii_case(model) {
            stored.last_used_ms = stored.last_used_ms.max(now_ms);
        }
        Ok(stored.state.clone())
    }

    pub fn insert(
        &mut self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        replay_state: NativeResponsesReplayState,
        now_ms: u64,
    ) {
        let _ = self
            .plan(local_key_id, response_id, candidate_id, now_ms)
            .prepare(replay_state)
            .commit(&mut self.store);
    }
}
