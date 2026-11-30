use super::{BTreeMap, BTreeSet, RuntimeCandidate};

/// Mutations queue projection work under the same lock as admission. Activity
/// stamps do not affect rotation and deliberately bypass invalidation.
#[derive(Clone, Debug, Default)]
pub(super) struct CandidateRegistry {
    entries: BTreeMap<String, RuntimeCandidate>,
    dirty: BTreeSet<String>,
}

impl std::ops::Deref for CandidateRegistry {
    type Target = BTreeMap<String, RuntimeCandidate>;

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl CandidateRegistry {
    pub(super) fn insert(&mut self, candidate: RuntimeCandidate) {
        self.dirty.insert(candidate.id.clone());
        self.entries.insert(candidate.id.clone(), candidate);
    }

    pub(super) fn remove(&mut self, id: &str) -> Option<RuntimeCandidate> {
        self.dirty.remove(id);
        self.entries.remove(id)
    }

    pub(super) fn get_mut(&mut self, id: &str) -> Option<&mut RuntimeCandidate> {
        let candidate = self.entries.get_mut(id)?;
        if !self.dirty.contains(id) {
            self.dirty.insert(id.to_owned());
        }
        Some(candidate)
    }

    #[cfg(test)]
    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut RuntimeCandidate> {
        self.mark_where(|_| true);
        self.entries.values_mut()
    }

    pub(super) fn record_used(&mut self, id: &str, now_ms: u64) {
        if let Some(candidate) = self.entries.get_mut(id) {
            candidate.last_used_at = Some(now_ms);
        }
    }

    pub(super) fn mark_for_rotation(&mut self, id: &str) {
        if self.entries.contains_key(id) && !self.dirty.contains(id) {
            self.dirty.insert(id.to_owned());
        }
    }

    pub(super) fn mark_where(&mut self, mut matches: impl FnMut(&RuntimeCandidate) -> bool) {
        for (id, candidate) in &self.entries {
            if matches(candidate) {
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
