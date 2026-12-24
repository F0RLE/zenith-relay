use super::{BTreeMap, BTreeSet, CooldownMetadata, RuntimeCandidate};
use std::collections::btree_map::Entry;

#[derive(Clone, Debug)]
pub(super) struct CandidateEntry {
    pub(super) candidate: RuntimeCandidate,
    // Provider observations belong to this registration, not serialized candidates.
    pub(super) cooldown_metadata: BTreeMap<String, CooldownMetadata>,
}

impl CandidateEntry {
    pub(super) fn retain_cooldowns(&mut self, mut keep: impl FnMut(&str, u64) -> bool) -> bool {
        let before = self.candidate.cooldowns.len();
        self.candidate
            .cooldowns
            .retain(|scope, at| keep(scope, *at));
        let changed = self.candidate.cooldowns.len() != before;
        if changed {
            self.reconcile_cooldown_metadata();
        }
        changed
    }

    fn reconcile_cooldown_metadata(&mut self) {
        self.cooldown_metadata
            .retain(|scope, _| self.candidate.cooldowns.contains_key(scope));
    }
}

/// Mutations queue projection work under the same lock as admission. Activity
/// stamps do not affect rotation and deliberately bypass invalidation.
#[derive(Clone, Debug, Default)]
pub(super) struct CandidateRegistry {
    entries: BTreeMap<String, CandidateEntry>,
    // Inventory changes go through insert/remove; observations never change
    // model membership. This index narrows lookup, not authorization.
    by_model: BTreeMap<String, BTreeSet<String>>,
    dirty: BTreeSet<String>,
}

impl std::ops::Index<&str> for CandidateRegistry {
    type Output = RuntimeCandidate;

    fn index(&self, id: &str) -> &Self::Output {
        &self.entries[id].candidate
    }
}

impl CandidateRegistry {
    fn unindex(&mut self, id: &str) {
        for model in &self.entries[id].candidate.models {
            let key = crate::model_id_key(model);
            if let Some(ids) = self.by_model.get_mut(&key) {
                ids.remove(id);
                if ids.is_empty() {
                    self.by_model.remove(&key);
                }
            }
        }
    }

    pub(super) fn insert(&mut self, candidate: RuntimeCandidate, new_registration: bool) {
        let previous = self.get(&candidate.id);
        if previous.is_none_or(|old| old.models != candidate.models) {
            if previous.is_some() {
                self.unindex(&candidate.id);
            }
            for model in &candidate.models {
                self.by_model
                    .entry(crate::model_id_key(model))
                    .or_default()
                    .insert(candidate.id.clone());
            }
        }
        self.dirty.insert(candidate.id.clone());
        match self.entries.entry(candidate.id.clone()) {
            Entry::Occupied(mut slot) => {
                let entry = slot.get_mut();
                entry.candidate = candidate;
                if new_registration {
                    entry.cooldown_metadata.clear();
                } else {
                    entry.reconcile_cooldown_metadata();
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(CandidateEntry {
                    candidate,
                    cooldown_metadata: BTreeMap::new(),
                });
            }
        }
    }

    pub(super) fn remove(&mut self, id: &str) -> Option<RuntimeCandidate> {
        self.entries.get(id)?;
        self.unindex(id);
        self.dirty.remove(id);
        self.entries.remove(id).map(|entry| entry.candidate)
    }

    pub(super) fn entry(&self, id: &str) -> Option<&CandidateEntry> {
        self.entries.get(id)
    }

    pub(super) fn entry_mut(&mut self, id: &str) -> Option<&mut CandidateEntry> {
        let entry = self.entries.get_mut(id)?;
        if !self.dirty.contains(id) {
            self.dirty.insert(id.to_owned());
        }
        Some(entry)
    }

    pub(super) fn get(&self, id: &str) -> Option<&RuntimeCandidate> {
        self.entry(id).map(|entry| &entry.candidate)
    }

    pub(super) fn get_mut(&mut self, id: &str) -> Option<&mut RuntimeCandidate> {
        self.entry_mut(id).map(|entry| &mut entry.candidate)
    }

    pub(super) fn contains_key(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &RuntimeCandidate> {
        self.entries.values().map(|entry| &entry.candidate)
    }

    pub(super) fn for_model(&self, model: &str) -> impl Iterator<Item = &RuntimeCandidate> {
        let ids = self.by_model.get(&crate::model_id_key(model));
        // Native image accounts can serve explicit IDs outside their catalogs.
        // For a dense route the ordered map is cheaper than N separate lookups.
        let scan = crate::runtime::is_image_model_id(model)
            || ids.is_some_and(|ids| ids.len() == self.entries.len());
        scan.then(|| self.values()).into_iter().flatten().chain(
            ids.filter(|_| !scan)
                .into_iter()
                .flatten()
                .filter_map(|id| self.get(id)),
        )
    }

    pub(super) fn record_used(&mut self, id: &str, now_ms: u64) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.candidate.last_used_at = Some(now_ms);
        }
    }

    pub(super) fn record_success(&mut self, id: &str, model: &str, now_ms: u64) -> bool {
        let Some(entry) = self.entries.get_mut(id) else {
            return false;
        };
        let mut recovered = true;
        let changed = entry.retain_cooldowns(|scope, at| {
            let expired = at <= now_ms;
            recovered &= expired;
            !expired || !super::cooldown_applies(scope, model)
        });
        entry.candidate.last_used_at = Some(now_ms);
        if changed && !self.dirty.contains(id) {
            self.dirty.insert(id.to_owned());
        }
        recovered
    }

    pub(super) fn mark_for_rotation(&mut self, id: &str) {
        if self.entries.contains_key(id) && !self.dirty.contains(id) {
            self.dirty.insert(id.to_owned());
        }
    }

    pub(super) fn mark_where(&mut self, mut matches: impl FnMut(&RuntimeCandidate) -> bool) {
        for (id, entry) in &self.entries {
            if matches(&entry.candidate) {
                self.dirty.insert(id.clone());
            }
        }
    }

    pub(super) fn replace_projection<V: PartialEq>(
        &mut self,
        previous: &mut BTreeMap<String, V>,
        next: BTreeMap<String, V>,
    ) -> bool {
        if *previous == next {
            return false;
        }
        for (id, value) in previous.iter() {
            if next.get(id) != Some(value) {
                self.mark_for_rotation(id);
            }
        }
        for id in next.keys() {
            if !previous.contains_key(id) {
                self.mark_for_rotation(id);
            }
        }
        *previous = next;
        true
    }

    pub(super) fn take_rotation_updates(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.dirty)
    }
}
