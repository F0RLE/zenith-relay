use super::{
    AccountTransport, AuthorizationIncarnation, CachedModelManifest, ExecutorRoute, GatewayRuntime,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Negative evidence belongs to one account incarnation, not to the global
/// model catalog. A late reply can update only the map captured before send.
#[derive(Clone, Debug, Default)]
pub(super) struct ClockRefusals(Arc<Mutex<BTreeMap<String, Instant>>>);

impl ClockRefusals {
    const TTL: Duration = Duration::from_secs(600);

    fn record(&self, model: &str, now: Instant) {
        let mut entries = crate::poison::mutex(&self.0);
        entries.retain(|_, until| *until > now);
        entries.insert(crate::model_id_key(model), now + Self::TTL);
    }

    fn blocks(&self, model: &str, now: Instant) -> bool {
        crate::poison::mutex(&self.0)
            .get(&crate::model_id_key(model))
            .is_some_and(|until| *until > now)
    }
}

impl ExecutorRoute {
    pub(crate) fn record_siwc_clock_refusal(&self) {
        if let Some(refusals) = &self.attempt.siwc_persistent {
            refusals.record(&self.source_model, Instant::now());
        }
    }
}

impl GatewayRuntime {
    fn siwc_clock_refusals(&self, route: &ExecutorRoute) -> Option<ClockRefusals> {
        if route.account_transport != AccountTransport::Siwc {
            return None;
        }
        let id = route.account_id.as_deref()?;
        crate::poison::mutex(&self.provider_metadata.codex_manifests)
            .get(id)
            .map(|manifest| manifest.clock_refusals.clone())
    }

    pub(crate) fn bind_siwc_persistent(&self, route: &mut ExecutorRoute) {
        route.attempt.siwc_persistent = self.siwc_clock_refusals(route);
    }

    pub(crate) fn siwc_clock_refused(&self, route: &ExecutorRoute) -> bool {
        self.siwc_clock_refusals(route)
            .is_some_and(|refusals| refusals.blocks(&route.source_model, Instant::now()))
    }

    #[cfg(test)]
    pub(crate) fn model_context_windows<'a>(
        &self,
        model: &str,
        native_candidate_ids: impl IntoIterator<Item = &'a str>,
    ) -> crate::catalog::context_policy::ModelContextWindows {
        self.context_evidence(model, native_candidate_ids, None).0
    }

    pub(crate) fn context_evidence<'a>(
        &self,
        model: &str,
        native_candidate_ids: impl IntoIterator<Item = &'a str>,
        api_max: Option<u64>,
    ) -> (
        crate::catalog::context_policy::ModelContextWindows,
        crate::catalog::context_policy::WindowOrigin,
    ) {
        use crate::catalog::context_policy::{AccountWindows, ModelContextWindows, WindowOrigin};

        let candidate_ids = native_candidate_ids.into_iter().collect::<Vec<_>>();
        if candidate_ids.is_empty() {
            let maximum_tokens = api_max
                .or_else(|| self.model_capabilities(model).context_limit)
                .filter(|tokens| *tokens > 0);
            let origin = if maximum_tokens.is_some() {
                WindowOrigin::Api
            } else {
                WindowOrigin::Unknown
            };
            return (
                ModelContextWindows {
                    default_tokens: None,
                    maximum_tokens,
                },
                origin,
            );
        }
        let model_id = crate::model_id_key(model);
        let bundled = self.official_codex_modes(model);
        let mut evidence = AccountWindows::default();
        for id in candidate_ids {
            let Some(account) = self.account_state.executors.get(id) else {
                continue;
            };
            let manifest = self.current_codex_model_manifest(id);
            let own = manifest
                .as_deref()
                .and_then(|m| m.get("models"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry["slug"]
                        .as_str()
                        .is_some_and(|slug| crate::model_id_key(slug) == model_id)
                });
            match account.transport() {
                AccountTransport::NativeResponses => {
                    if let Some(card) = own.filter(|c| c["visibility"] != "hide") {
                        evidence.include(card, false);
                    }
                }
                AccountTransport::Siwc => evidence.subscription(own, bundled.as_ref()),
                AccountTransport::ExcelBasisPoints => evidence.subscription(None, bundled.as_ref()),
            }
        }
        let origin = if evidence.estimated {
            WindowOrigin::ClientEstimate
        } else if evidence.windows == ModelContextWindows::default() {
            WindowOrigin::Unknown
        } else {
            WindowOrigin::Account
        };
        if origin != WindowOrigin::Unknown {
            evidence.windows.maximum_tokens = evidence
                .windows
                .maximum_tokens
                .into_iter()
                .chain(api_max)
                .min();
        }
        (evidence.windows, origin)
    }

    pub fn set_official_codex_ultra_models(&self, models: BTreeMap<String, Value>) {
        self.set_official_codex_modes(models);
    }

    pub fn set_official_codex_modes(&self, models: BTreeMap<String, Value>) {
        *crate::poison::mutex(&self.provider_metadata.official_codex_modes) = models;
    }

    pub(crate) fn official_codex_modes(&self, model: &str) -> Option<Value> {
        crate::poison::mutex(&self.provider_metadata.official_codex_modes)
            .get(&crate::model_id_key(model))
            .cloned()
    }

    pub(crate) fn codex_model_manifest_context(
        &self,
        candidate_id: &str,
    ) -> Option<(Option<String>, u64)> {
        let account = self.account_state.executors.get(candidate_id)?;
        Some((
            crate::poison::read(&account.subscription_plan_type).clone(),
            account.image_bridge_revision.load(Ordering::Acquire),
        ))
    }

    #[cfg(test)]
    pub(crate) fn remember_codex_model_manifest(
        &self,
        candidate_id: &str,
        manifest_payload: Value,
        _observed_at_ms: u64,
    ) {
        if let Some(context) = self.codex_model_manifest_context(candidate_id) {
            self.remember_authorized_codex_model_manifest(
                candidate_id,
                manifest_payload,
                AuthorizationIncarnation::Source,
                context,
            );
        }
    }

    pub(crate) fn remember_authorized_codex_model_manifest(
        &self,
        candidate_id: &str,
        manifest_payload: Value,
        authorization: AuthorizationIncarnation,
        account_context: (Option<String>, u64),
    ) -> bool {
        let Some(account) = self.account_state.executors.get(candidate_id) else {
            return false;
        };
        let plan = crate::poison::read(&account.subscription_plan_type);
        let scheduler = self.lock_scheduler();
        let revision = authorization.token_revision();
        let _credential = revision.and_then(|revision| revision.guard());
        if scheduler.candidate(candidate_id).is_none()
            || !account.active.load(Ordering::Acquire)
            || *plan != account_context.0
            || account.image_bridge_revision.load(Ordering::Acquire) != account_context.1
            || (revision.is_some() && _credential.is_none())
            || matches!(authorization, AuthorizationIncarnation::Agent(expected)
                if account.agent_identity_revision.load(Ordering::Acquire) != expected)
        {
            return false;
        }
        let mut manifests = crate::poison::mutex(&self.provider_metadata.codex_manifests);
        let clock_refusals = manifests
            .get(candidate_id)
            .filter(|old| {
                old.authorization == authorization && old.account_context == account_context
            })
            .map(|old| old.clock_refusals.clone())
            .unwrap_or_default();
        manifests.insert(
            candidate_id.to_string(),
            CachedModelManifest {
                manifest_payload: Arc::new(manifest_payload),
                authorization: authorization.clone(),
                account_context,
                clock_refusals,
            },
        );
        true
    }

    /// Revalidate the owning account before using cached picker evidence.
    /// A turn can inspect one card without copying the entire catalog or
    /// holding the scheduler lock while scanning it.
    pub(crate) fn current_codex_model_manifest(&self, candidate_id: &str) -> Option<Arc<Value>> {
        let account = self.account_state.executors.get(candidate_id)?;
        let plan = crate::poison::read(&account.subscription_plan_type);
        let scheduler = self.lock_scheduler();
        if !account.active.load(Ordering::Acquire) || scheduler.candidate(candidate_id).is_none() {
            return None;
        }
        let mut manifests = crate::poison::mutex(&self.provider_metadata.codex_manifests);
        let manifest = manifests.get(candidate_id)?;
        let revision = manifest.authorization.token_revision();
        let credential = revision.and_then(|revision| revision.guard());
        let current = *plan == manifest.account_context.0
            && account.image_bridge_revision.load(Ordering::Acquire) == manifest.account_context.1
            && (revision.is_none() || credential.is_some())
            && !matches!(manifest.authorization, AuthorizationIncarnation::Agent(expected)
                if account.agent_identity_revision.load(Ordering::Acquire) != expected);
        let result = current.then(|| Arc::clone(&manifest.manifest_payload));
        drop(credential);
        if !current {
            manifests.remove(candidate_id);
        }
        result
    }

    pub(crate) fn stale_codex_model_manifests<'a>(
        &self,
        candidate_ids: impl IntoIterator<Item = &'a str>,
    ) -> Vec<(String, Value)> {
        candidate_ids
            .into_iter()
            .filter_map(|candidate_id| {
                let manifest = self.current_codex_model_manifest(candidate_id)?;
                Some((candidate_id.to_string(), (*manifest).clone()))
            })
            .collect()
    }
}

#[test]
fn siwc_clock_refusal_is_scoped_and_expires_without_a_probe() {
    let account = ClockRefusals::default();
    let pending = account.clone();
    let now = Instant::now();
    pending.record("gpt-test", now);
    assert!(account.blocks("GPT-test", now));
    assert!(!account.blocks("gpt-other", now));
    assert!(!ClockRefusals::default().blocks("gpt-test", now));
    assert!(!account.blocks("gpt-test", now + ClockRefusals::TTL));
}
