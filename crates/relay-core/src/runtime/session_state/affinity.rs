mod response;
mod route;
mod turn;

use super::super::{CandidateLease, GatewayRuntime, ResponseAffinityBinding};
use crate::usage::StreamSettlementDiagnostics;
use sha2::{Digest, Sha256};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

// Order each key's in-memory decision and durable write, including across
// replacement runtimes. Stripes bound lock storage without serializing every
// chat. Never hold the scheduler lock during store I/O.
static PROMPT_AFFINITY_LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

struct PromptWrite {
    binding: ResponseAffinityBinding,
    // Keep the decision ordered until the durable write, even across a graph swap.
    _ordered: MutexGuard<'static, ()>,
}

pub(crate) struct TurnPersistence<'a> {
    prompt: Option<PromptWrite>,
    timing: Option<&'a mut StreamSettlementDiagnostics>,
}

impl GatewayRuntime {
    pub(in crate::runtime) fn lock_prompt_affinity(
        &self,
        key: &str,
    ) -> Option<MutexGuard<'static, ()>> {
        self.response_affinity_store.as_ref().map(|_| {
            let mut hash = DefaultHasher::new();
            key.hash(&mut hash);
            crate::poison::mutex(
                &PROMPT_AFFINITY_LOCKS[(hash.finish() as usize) % PROMPT_AFFINITY_LOCKS.len()],
            )
        })
    }

    pub(crate) fn prompt_affinity_key(
        &self,
        local_key_id: &str,
        model: &str,
        prompt_cache_key: Option<&str>,
        client_affinity_id: Option<&str>,
    ) -> Option<String> {
        // Codex normally supplies prompt_cache_key. Older clients do not, but
        // still send a privacy-safe session/thread fingerprint. Keep that
        // session on the successful candidate so provider-side prefix caches
        // survive normal key rotation; explicit cache keys remain stronger.
        let (material_kind, material) = prompt_cache_key
            // Provider cache keys are opaque: check blanks without merging
            // distinct supplied values into the same local affinity binding.
            .filter(|cache_key| !cache_key.trim().is_empty())
            .map(|cache_key| ("cache", cache_key))
            .or_else(|| {
                client_affinity_id
                    .map(str::trim)
                    .filter(|affinity_id| !affinity_id.is_empty())
                    .map(|affinity_id| ("session", affinity_id))
            })?;
        let digest = hex::encode(Sha256::digest(
            format!(
                "prompt\0{}\0{}\0{}\0{}",
                local_key_id,
                crate::model_id_key(model),
                material_kind,
                material,
            )
            .as_bytes(),
        ));
        // Keep the material class in the opaque scheduler key so selection
        // can give explicit provider cache keys a stronger owner preference
        // without changing normal session-based rotation.
        Some(format!(
            "{}{}",
            if material_kind == "cache" {
                "cache:"
            } else {
                "session:"
            },
            digest
        ))
    }

    #[cfg(test)]
    pub(crate) fn bind_prompt_affinity(&self, key: Option<&str>, candidate_id: &str, now_ms: u64) {
        let pending = self.prepare_prompt(key, candidate_id, None, now_ms, None);
        self.persist_prompt(pending, None);
    }

    pub(crate) fn bind_prompt_affinity_for_lease(
        &self,
        key: Option<&str>,
        lease: &CandidateLease,
        now_ms: u64,
    ) {
        let pending = self.prepare_prompt(key, &lease.candidate_id, Some(lease), now_ms, None);
        self.persist_prompt(pending, None);
    }

    pub(crate) fn prepare_stream_affinity<'a>(
        &self,
        key: Option<&str>,
        lease: &CandidateLease,
        now_ms: u64,
        mut timing: Option<&'a mut StreamSettlementDiagnostics>,
    ) -> TurnPersistence<'a> {
        let started = timing.as_ref().and(key).map(|_| Instant::now());
        let mut prompt = self.prepare_prompt(
            key,
            &lease.candidate_id,
            Some(lease),
            now_ms,
            timing.as_deref_mut(),
        );
        if prompt.is_some()
            && !self
                .response_affinity_store
                .as_ref()
                .is_some_and(|store| store.atomic_batches())
        {
            self.persist_prompt(prompt.take(), timing.as_deref_mut());
        }
        if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
            stats.prompt_affinity_ms = Some(start.elapsed().as_millis() as u64);
        }
        TurnPersistence { prompt, timing }
    }

    fn persist_prompt(
        &self,
        prompt: Option<PromptWrite>,
        timing: Option<&mut StreamSettlementDiagnostics>,
    ) {
        if let (Some(pending), Some(store)) = (prompt, &self.response_affinity_store) {
            store.write_observed(
                &pending.binding,
                timing.map(|stats| &mut stats.prompt_store),
            );
        }
    }

    fn prepare_prompt(
        &self,
        key: Option<&str>,
        candidate_id: &str,
        lease: Option<&CandidateLease>,
        now_ms: u64,
        mut timing: Option<&mut StreamSettlementDiagnostics>,
    ) -> Option<PromptWrite> {
        let key = key?;
        if lease.is_some_and(|lease| !Arc::ptr_eq(&self.scheduler, &lease.scheduler)) {
            return None;
        }
        let started = timing.as_ref().map(|_| Instant::now());
        let ordered = self.lock_prompt_affinity(key);
        if let (Some(stats), Some(start), Some(_)) = (timing.as_deref_mut(), started, &ordered) {
            stats.prompt_lock_wait_ms = Some(start.elapsed().as_millis() as u64);
        }
        let started = timing.as_ref().map(|_| Instant::now());
        let mut scheduler = match lease {
            Some(lease) => crate::poison::mutex(&lease.scheduler),
            None => self.lock_scheduler(),
        };
        if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
            stats.prompt_scheduler_wait_ms = Some(start.elapsed().as_millis() as u64);
        }
        let started = timing.as_ref().map(|_| Instant::now());
        let binding = (|| {
            let mut read = None;
            if let Some(lease) = lease {
                let (observed_key, observed_revision) = lease.prompt_owner.as_ref()?;
                if observed_key != key
                    || scheduler.candidate_permission_revision(candidate_id)
                        != lease.candidate_permission_revision
                {
                    return None;
                }
                let current = scheduler.prompt_affinity_binding(key, now_ms);
                if current.as_ref().map(|(_, revision)| *revision) == *observed_revision {
                    read = crate::poison::mutex(&lease.dispatched_attempt)
                        .cache_read
                        .take();
                }
                let same_owner = current
                    .as_ref()
                    .is_some_and(|(owner, _)| owner == candidate_id);
                if !same_owner
                    && current.as_ref().map(|(_, revision)| *revision) != *observed_revision
                {
                    scheduler.remember_prompt_affinity_spillover(key, candidate_id, now_ms);
                    return None;
                }
            }
            let bound = scheduler.bind_prompt_affinity_sticky(key, candidate_id, now_ms);
            if let Some((observed, units)) = read {
                scheduler.observe_prompt_read(key, candidate_id, observed, units);
            }
            if !bound {
                return None;
            }
            ordered.as_ref()?;
            scheduler.prompt_affinity_snapshot(key, now_ms)
        })();
        drop(scheduler);
        if let (Some(stats), Some(start)) = (timing, started) {
            stats.prompt_scheduler_ms = Some(start.elapsed().as_millis() as u64);
        }
        let (candidate_id, expires_at_ms) = binding?;
        Some(PromptWrite {
            binding: ResponseAffinityBinding {
                key: key.to_owned(),
                candidate_id,
                expires_at_ms,
            },
            _ordered: ordered?,
        })
    }

    pub(in crate::runtime) fn restore_prompt_affinity_from_store(&self, key: &str, now_ms: u64) {
        let Some(store) = self.response_affinity_store.as_ref() else {
            return;
        };
        // Warm memory needs neither disk I/O nor a wait for a pending write.
        if self.lock_scheduler().has_prompt_affinity(key, now_ms) {
            return;
        }
        let _persistence = self.lock_prompt_affinity(key);
        if self.lock_scheduler().has_prompt_affinity(key, now_ms) {
            return;
        }
        let Ok(Some(binding)) = store.find(key, now_ms) else {
            return;
        };
        let mut scheduler = self.lock_scheduler();
        let owner = scheduler
            .candidate(&binding.candidate_id)
            .map(|candidate| candidate.id.clone());
        if let Some(owner) = owner {
            scheduler.restore_prompt_affinity(key, &owner, binding.expires_at_ms, now_ms);
        }
    }

    pub(crate) fn reject_prompt_affinity(&self, lease: &CandidateLease) -> bool {
        let Some((key, Some(revision))) = &lease.prompt_owner else {
            return false;
        };
        if !Arc::ptr_eq(&self.scheduler, &lease.scheduler) {
            return false;
        }
        self.remove_prompt_affinity(key, lease.candidate_id(), |scheduler| {
            scheduler.candidate_permission_revision(lease.candidate_id())
                == lease.candidate_permission_revision
                && scheduler
                    .prompt_affinity_binding(key, crate::unix_time_ms())
                    .is_some_and(|(_, current)| current == *revision)
        })
    }

    #[cfg(test)]
    pub(crate) fn invalidate_prompt_affinity(&self, key: Option<&str>, candidate_id: &str) -> bool {
        key.is_some_and(|key| self.remove_prompt_affinity(key, candidate_id, |_| true))
    }

    fn remove_prompt_affinity(
        &self,
        key: &str,
        candidate_id: &str,
        matches_binding: impl FnOnce(&mut crate::PoolScheduler) -> bool,
    ) -> bool {
        let _persistence = self.lock_prompt_affinity(key);
        let invalidated = {
            let mut scheduler = self.lock_scheduler();
            matches_binding(&mut scheduler)
                && scheduler.invalidate_prompt_affinity_for_candidate(key, candidate_id)
        };
        if invalidated && let Some(store) = self.response_affinity_store.as_ref() {
            let _ = store.delete(key);
        }
        invalidated
    }
}
