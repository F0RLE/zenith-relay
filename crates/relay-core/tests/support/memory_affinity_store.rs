use std::collections::BTreeMap;
use std::sync::Mutex;
use zenith_relay_core::{ResponseAffinityBinding, ResponseAffinityStore};

#[derive(Default)]
pub(super) struct MemoryAffinityStore {
    bindings: Mutex<BTreeMap<String, ResponseAffinityBinding>>,
}

impl ResponseAffinityStore for MemoryAffinityStore {
    fn load(&self, now_ms: u64) -> Result<Vec<ResponseAffinityBinding>, String> {
        Ok(self
            .bindings
            .lock()
            .unwrap()
            .values()
            .filter(|binding| binding.expires_at_ms > now_ms)
            .cloned()
            .collect())
    }

    fn find(&self, key: &str, now_ms: u64) -> Result<Option<ResponseAffinityBinding>, String> {
        Ok(self
            .bindings
            .lock()
            .unwrap()
            .get(key)
            .filter(|binding| binding.expires_at_ms > now_ms)
            .cloned())
    }

    fn upsert(&self, binding: &ResponseAffinityBinding) -> Result<(), String> {
        self.bindings
            .lock()
            .unwrap()
            .insert(binding.key.clone(), binding.clone());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.bindings.lock().unwrap().remove(key);
        Ok(())
    }

    fn delete_candidate(&self, candidate_id: &str) -> Result<(), String> {
        self.bindings
            .lock()
            .unwrap()
            .retain(|_, binding| binding.candidate_id != candidate_id);
        Ok(())
    }
}
