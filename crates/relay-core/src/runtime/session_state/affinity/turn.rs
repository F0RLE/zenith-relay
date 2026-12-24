use super::{GatewayRuntime, PromptWrite, ResponseAffinityBinding, TurnPersistence};
use crate::runtime::ExecutorRoute;
use crate::usage::StreamSettlementDiagnostics;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

// Mutations of a response/call and its route must have the same order in
// memory and on disk. Acquire stripes in index order, never during selection.
static LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

pub(super) fn lock_keys<'a>(keys: impl Iterator<Item = &'a str>) -> Vec<MutexGuard<'static, ()>> {
    let mut stripes = 0_u64;
    for key in keys {
        let mut hash = DefaultHasher::new();
        key.hash(&mut hash);
        stripes |= 1 << (hash.finish() % 64);
    }
    let mut guards = Vec::with_capacity(stripes.count_ones() as usize);
    while stripes != 0 {
        guards.push(crate::poison::mutex(
            &LOCKS[stripes.trailing_zeros() as usize],
        ));
        stripes &= stripes - 1;
    }
    guards
}

impl GatewayRuntime {
    pub(crate) fn bind_turn_affinity<'a>(
        &self,
        local_key_id: &str,
        call_ids: impl IntoIterator<Item = &'a str>,
        response_id: Option<&str>,
        route: &ExecutorRoute,
        now_ms: u64,
        stream: Option<TurnPersistence<'_>>,
    ) {
        let (mut prompt, mut timing) = stream
            .map(|stream| (stream.prompt, stream.timing))
            .unwrap_or_default();
        // Lock order: prompt stripe, ordered turn stripes, scheduler. No store
        // call while holding the scheduler. Legacy stores keep independent writes.
        let store = self.response_affinity_store.as_deref();
        let mut seen = HashSet::new();
        let mut keys = call_ids
            .into_iter()
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 256 && seen.insert(*id))
            .filter_map(|id| self.tool_call_affinity_key(local_key_id, id))
            .chain(self.response_affinity_key(response_id))
            .peekable();
        if keys.peek().is_none() {
            self.persist_prompt(prompt, timing);
            return;
        }
        let fingerprint = self.continuation_route_fingerprint(route);
        let expires_at_ms = now_ms.saturating_add(crate::RESPONSE_AFFINITY_TTL_MS);
        // Bound the transaction even for a large terminal-only legacy batch.
        while keys.peek().is_some() {
            let batch: Vec<_> = keys.by_ref().take(1_024).collect();
            let _ordered = store.map(|_| lock_keys(batch.iter().map(String::as_str)));
            let mut bindings = Vec::new();
            for key in batch {
                if !self.bind_completed_owner(key.clone(), &route.candidate_id, now_ms) {
                    continue;
                }
                let route_key = fingerprint.as_ref().map(|_| format!("route:{key}"));
                if store.is_some() {
                    bindings.push(ResponseAffinityBinding {
                        key,
                        candidate_id: route.candidate_id.clone(),
                        expires_at_ms,
                    });
                }
                if let (Some(route_key), Some(owner)) = (route_key, &fingerprint) {
                    crate::poison::mutex(&self.continuation_state.routes).bind(
                        route_key.clone(),
                        owner.clone(),
                        now_ms,
                    );
                    if store.is_some() {
                        bindings.push(ResponseAffinityBinding {
                            key: route_key,
                            candidate_id: owner.clone(),
                            expires_at_ms,
                        });
                    }
                }
            }
            if let Some(store) = store.filter(|_| !bindings.is_empty()) {
                write_turn(store, bindings, prompt.take(), timing.as_deref_mut());
            }
        }
        // The route can be retired after the prompt decision.
        self.persist_prompt(prompt, timing);
    }
}

fn write_turn(
    store: &dyn crate::runtime::ResponseAffinityStore,
    mut bindings: Vec<ResponseAffinityBinding>,
    prompt: Option<PromptWrite>,
    mut timing: Option<&mut StreamSettlementDiagnostics>,
) {
    let started = timing.as_ref().map(|_| Instant::now());
    let rows = bindings.len();
    let write = |batch: &[ResponseAffinityBinding],
                 stats: Option<&mut StreamSettlementDiagnostics>| {
        match stats {
            Some(stats) => store.upsert_batch_observed(batch, &mut stats.route_store_phases),
            None => store.upsert_batch(batch),
        }
    };
    let result = if let Some(PromptWrite { binding, _ordered }) = prompt {
        bindings.push(binding);
        let combined = write(&bindings, timing.as_deref_mut());
        if let Some(stats) = timing.as_deref_mut() {
            stats.prompt_batch_failed = Some(combined.is_err());
        }
        if combined.is_err() {
            // Atomic rollback: a failed soft preference must not discard the
            // response/call ownership. Retry local writes separately, never a send.
            store.write_observed(
                &bindings[rows],
                timing.as_deref_mut().map(|stats| &mut stats.prompt_store),
            );
            write(&bindings[..rows], timing.as_deref_mut())
        } else {
            combined
        }
    } else {
        write(&bindings, timing.as_deref_mut())
    };
    if let (Some(stats), Some(start)) = (timing, started) {
        *stats.route_store_ms.get_or_insert(0) += start.elapsed().as_millis() as u64;
        *stats.route_store_rows.get_or_insert(0) += rows as u64;
        *stats.route_store_failed.get_or_insert(false) |= result.is_err();
        if let Ok(Some(wait)) = result {
            *stats.route_store_wait_ms.get_or_insert(0) += wait.as_millis() as u64;
        }
    }
}
