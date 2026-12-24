//! Prepare native replay retention without holding the shared history lock.
use super::{
    BoundedStateStore, NativeResponsesReplayState as Replay, NativeResponsesReplayStore, ReplayKey,
    StoredState,
};
use crate::usage::NativeReplayPressure;

struct Head {
    key: ReplayKey,
    stored: StoredState<Replay>,
}

pub(super) struct RetentionPlan<'a> {
    key: &'a str,
    id: &'a str,
    owner: &'a str,
    now: u64,
    entry_limit: usize,
    budget: usize,
    capacity: usize,
    heads: Vec<Head>,
}

impl NativeResponsesReplayStore {
    pub(super) fn plan<'a>(
        &self,
        key: &'a str,
        id: &'a str,
        owner: &'a str,
        now: u64,
    ) -> RetentionPlan<'a> {
        let store = &self.store;
        let heads = store
            .entries
            .iter()
            .filter(|((k, r), entry)| {
                !entry.superseded
                    && (k != key || r != id)
                    && now.saturating_sub(entry.observed_at_ms) <= store.ttl_ms
            })
            .map(|(key, stored)| Head {
                key: key.clone(),
                stored: stored.clone(),
            })
            .collect();
        RetentionPlan {
            key,
            id,
            owner,
            now,
            entry_limit: store.entry_limit(),
            budget: store.max_total_bytes,
            capacity: store.max_entries,
            heads,
        }
    }
}

pub(super) struct Prepared<'a> {
    plan: RetentionPlan<'a>,
    measured: Option<(Replay, usize)>,
    predecessors: Vec<Replay>,
    replacements: Vec<(Head, Replay, usize)>,
    pressure: Option<NativeReplayPressure>,
}

impl<'a> RetentionPlan<'a> {
    pub(super) fn prepare(mut self, replay: Replay) -> Prepared<'a> {
        let mut measured = NativeResponsesReplayStore::measure(replay, self.entry_limit);
        let mut predecessors = Vec::new();
        let mut replacements = Vec::new();
        let mut pressure = None;
        if let Some((next, bytes)) = &measured {
            let mut heads = std::mem::take(&mut self.heads);
            heads.retain(|head| {
                let prior = &head.stored;
                if head.key.0 == self.key
                    && prior.candidate_id == self.owner
                    && prior.state.is_materialized_predecessor_of(next)
                {
                    predecessors.push(prior.state.clone());
                    return false;
                }
                true
            });
            // Superseded snapshots already go first. Only pay the codec cost
            // if a head would still be lost specifically to the byte limit.
            let mut need = heads
                .iter()
                .fold(*bytes, |n, h| n.saturating_add(h.stored.size_bytes))
                .saturating_sub(self.budget);
            if need > 0 && heads.len() < self.capacity {
                let mut stats = NativeReplayPressure {
                    excess_bytes: need as u64,
                    ..Default::default()
                };
                heads.sort_unstable_by_key(|h| (h.stored.last_used_ms, h.stored.observed_at_ms));
                for head in heads {
                    let old = &head.stored;
                    if let Some((packed, size)) = old.state.compact(old.size_bytes) {
                        need = need.saturating_sub(old.size_bytes - size);
                        replacements.push((head, packed, size));
                        if need == 0 {
                            break;
                        }
                    }
                }
                // Keep the newest turn ready unless even packing every cold
                // head would lose a live conversation. The decoded limit and
                // predecessor checks above always use the original input.
                if need > 0
                    && let Some((packed, size)) = next.compact(*bytes)
                {
                    stats.incoming_saved_bytes = Some((*bytes - size) as u64);
                    measured = Some((packed, size));
                }
                pressure = Some(stats);
            }
        }
        Prepared {
            plan: self,
            measured,
            predecessors,
            replacements,
            pressure,
        }
    }
}

impl Prepared<'_> {
    pub(super) fn commit(
        self,
        store: &mut BoundedStateStore<Replay>,
    ) -> Option<NativeReplayPressure> {
        let plan = self.plan;
        let mut pressure = self.pressure;
        for (head, packed, size) in self.replacements {
            // Admission, eviction and readers can all race the compression.
            // Never replace a newer snapshot or resurrect a removed entry.
            if let Some(entry) = store.entries.get_mut(&head.key)
                && !entry.superseded
                && entry.observed_at_ms == head.stored.observed_at_ms
                && entry.last_used_ms == head.stored.last_used_ms
                && entry.candidate_id == head.stored.candidate_id
                && entry.state.same_snapshot(&head.stored.state)
                && entry.size_bytes > size
            {
                let saved = entry.size_bytes - size;
                if let Some(stats) = pressure.as_mut() {
                    stats.packed_heads += 1;
                    stats.reclaimed_bytes += saved as u64;
                }
                store.total_bytes -= saved;
                entry.state = packed;
                entry.size_bytes = size;
            }
        }
        let evictions = store.insert(
            plan.key,
            plan.id,
            plan.owner,
            self.measured,
            plan.now,
            |old, _| self.predecessors.iter().any(|p| p.same_snapshot(old)),
        );
        if let Some(stats) = pressure.as_mut() {
            stats.byte_budget_evictions = evictions;
            if evictions.is_some() {
                stats.reclaimed_bytes += stats.incoming_saved_bytes.unwrap_or_default();
            } else {
                stats.incoming_saved_bytes = None;
            }
        }
        pressure
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn history(text: &str) -> Replay {
        Replay::from_response(
            &json!({"input":text.repeat(320_000)}),
            "model",
            &json!({"id":"test","output":[]}),
        )
        .unwrap()
        .1
    }

    #[test]
    fn stale_pressure_plan_cannot_replace_or_resurrect_a_head() {
        for replace in [false, true] {
            let mut cache = NativeResponsesReplayStore::with_limits(3, 100, 480_000, 480_000);
            cache.insert("key", "old", "a", history("A"), 1);
            let pending = cache.plan("key", "new", "b", 2).prepare(history("B"));
            assert_eq!(pending.replacements.len(), 1);
            if replace {
                // Identical identifiers and timestamp; only snapshot identity differs.
                let small = history("");
                cache.insert("key", "old", "a", small.clone(), 1);
                let stats = pending.commit(&mut cache.store).unwrap();
                assert_eq!((stats.packed_heads, stats.reclaimed_bytes), (0, 0));
                assert!(
                    cache
                        .get("key", "old", "a", 3)
                        .unwrap()
                        .same_snapshot(&small)
                );
            } else {
                cache.store.prune(102);
                let stats = pending.commit(&mut cache.store).unwrap();
                assert_eq!((stats.packed_heads, stats.reclaimed_bytes), (0, 0));
                assert!(cache.get("key", "old", "a", 102).is_none());
            }
            assert!(cache.get("key", "new", "b", 102).is_some());
            assert!(cache.store.total_bytes <= cache.store.max_total_bytes);
        }
    }

    #[test]
    fn a_cold_head_is_packed_before_an_active_parent() {
        let mut cache = NativeResponsesReplayStore::with_limits(8, 100, 800_000, 800_000);
        let active = history("A");
        let cold = history("B");
        cache.insert("key", "active", "a", active.clone(), 1);
        cache.insert("key", "cold", "b", cold.clone(), 2);
        cache.for_turn("key", "active", "a", "model", 3).unwrap();
        let pending = cache.plan("key", "new", "c", 4).prepare(history("C"));
        let stats = pending.commit(&mut cache.store).unwrap();
        assert_eq!(stats.packed_heads, 1);
        assert_eq!(stats.incoming_saved_bytes, None);
        assert_eq!(stats.byte_budget_evictions, Some(0));
        assert!(
            cache
                .get("key", "active", "a", 4)
                .unwrap()
                .same_snapshot(&active)
        );
        let restored = cache.get("key", "cold", "b", 4).unwrap();
        assert!(!restored.same_snapshot(&cold));
        // Both forms still identify their exact successor. Replacing the
        // hot one needs no compression because its old snapshot goes first.
        for (prior, owner) in [(&restored, "b"), (&active, "a")] {
            let body = prior
                .replay_request(&json!({"input":"next"}), "model", false)
                .unwrap();
            let next = Replay::from_response(&body, "model", &json!({"id":"next","output":[]}))
                .unwrap()
                .1;
            let pending = cache.plan("key", "next", owner, 5).prepare(next);
            assert_eq!(pending.predecessors.len(), 1);
            if owner == "a" {
                assert!(pending.commit(&mut cache.store).is_none());
            }
        }
        let miss = cache
            .for_turn("key", "active", "a", "model", 5)
            .unwrap_err();
        assert_eq!(
            miss.native_replay_miss(),
            Some(crate::usage::NativeReplayMiss::Superseded)
        );
    }

    #[test]
    fn packing_the_incoming_turn_is_a_last_resort_and_still_enforces_the_floor() {
        let mut cache = NativeResponsesReplayStore::with_limits(8, 100, 360_000, 360_000);
        cache.insert("key", "a", "owner", history("A"), 1);
        for (now, id) in [(2, "b"), (3, "c"), (4, "d"), (5, "e")] {
            let pending = cache.plan("key", id, "owner", now).prepare(history(id));
            let stats = pending.commit(&mut cache.store).unwrap();
            assert_eq!(stats.packed_heads, u32::from(now == 2));
            let saved = stats.incoming_saved_bytes.unwrap();
            assert!(saved > 200_000 && stats.reclaimed_bytes >= saved);
            assert_eq!(stats.byte_budget_evictions, Some(u32::from(now == 5)));
            assert!(cache.memory_usage().1 <= 360_000);
            assert_eq!(cache.get("key", id, "owner", now).unwrap(), history(id));
            assert!(cache.get("other", id, "owner", now).is_none());
        }
        assert_eq!(cache.memory_usage().0, 4);
        let miss = cache.for_turn("key", "a", "owner", "model", 5).unwrap_err();
        assert_eq!(
            miss.native_replay_miss(),
            Some(crate::usage::NativeReplayMiss::ByteBudget)
        );
        assert!(cache.get("key", "e", "owner", 105).is_some());
        assert!(cache.get("key", "e", "owner", 106).is_none());
    }

    #[test]
    fn default_replay_budget_keeps_ten_large_compressible_chats() {
        let mut store = NativeResponsesReplayStore::default();
        let mut original = 0;
        for n in 0..10 {
            let input = json!([{"role":"user","content":format!(
                "chat {n}: {}", "synthetic history ".repeat(106_000)
            )}]);
            let response = json!({"id":format!("response-{n}"),"output":[]});
            let (id, state) =
                Replay::from_response(&json!({"input":input}), "model", &response).unwrap();
            original += serde_json::to_vec(&state).unwrap().len();
            store.insert("key", &id, "owner", state, n);
        }
        let (entries, bytes, limit) = store.memory_usage();
        assert!(
            original > limit && bytes <= limit,
            "native replay: heads={entries} original={original} charged={bytes} limit={limit}"
        );
        assert_eq!(entries, 10);
        for n in 0..10 {
            let id = format!("response-{n}");
            let snapshot = store.for_turn("key", &id, "owner", "model", 10).unwrap();
            let full = snapshot
                .replay_request(&json!({"input":"next"}), "model", false)
                .unwrap();
            assert_eq!(
                full["input"][0]["content"],
                format!("chat {n}: {}", "synthetic history ".repeat(106_000))
            );
        }
        assert_eq!(store.memory_usage(), (entries, bytes, limit));
    }
}
