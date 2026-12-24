//! Route ownership shares the existing bounded affinity and persistence
//! infrastructure. Only fingerprints are durable; conversation state is not.
use crate::protocol::previous_response_id;
use crate::protocol::tool_links::{
    request_call_ids, request_result_ids, responses_output_call_ids,
};
use crate::runtime::{ExecutorRoute, GatewayRuntime};
use crate::usage::ContinuationMismatch as Mismatch;
use crate::{AdapterError, AdapterResult, WireApi};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

/// Pure observations of a single, immutable admission request. Never memoize
/// a route owner, account state, permissions or the admission decision.
#[derive(Default)]
struct HistoryChecks<'a> {
    responses_keys: BTreeMap<String, Option<String>>,
    unpaired: BTreeMap<WireApi, Vec<&'a str>>,
    gemini: std::cell::OnceCell<Result<Option<String>, ()>>,
}

impl<'a> HistoryChecks<'a> {
    fn unpaired(&mut self, request: &'a Value, client: WireApi) -> &[&'a str] {
        self.unpaired.entry(client).or_insert_with(|| {
            let mut results = request_result_ids(request, client).peekable();
            if results.peek().is_none() {
                return Vec::new();
            }
            let calls = request_call_ids(request, client).collect::<HashSet<_>>();
            results.filter(|id| !calls.contains(id)).collect()
        })
    }
}

impl ExecutorRoute {
    pub(crate) fn supports_message_threads(&self) -> bool {
        if self.client_wire_api != WireApi::Messages
            || !self.adapter.is_passthrough()
            || self.account_id.is_some()
            || self.cache_write_ttl != crate::CacheWriteTtl::Provider
        {
            return false;
        }
        let feature = self
            .route_capability
            .as_ref()
            .filter(|row| row.upstream_wire_api == WireApi::Messages)
            .and_then(|row| row.features.get(&crate::ProtocolFeature::MessageThreads));
        match feature {
            Some(crate::CapabilityStatus::Unsupported) => false,
            Some(crate::CapabilityStatus::Confirmed) => true,
            // The Claude API documents this beta on its direct Messages
            // endpoint. Workspace eligibility is decided by Anthropic.
            _ => crate::providers::claude::is_messages_endpoint(&self.upstream_url),
        }
    }
}

impl GatewayRuntime {
    /// Remember only hashed call ownership, even when full history cannot be
    /// materialized or retained. This is volatile and shares its bounded
    /// TTL store with route ownership; it never authorizes a different route.
    pub(super) fn bind_response_tool_ownership(
        &self,
        local_key_id: &str,
        candidate_id: &str,
        model: &str,
        upstream: &Value,
        now_ms: u64,
    ) {
        let response = upstream
            .pointer("/response/response")
            .or_else(|| upstream.get("response"))
            .unwrap_or(upstream);
        if crate::protocol::completion::ResponseCompletion::from_body(response)
            != crate::protocol::completion::ResponseCompletion::Completed
        {
            return;
        }
        let Some(response_id) = response.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(scope) =
            response_tool_ownership_scope(local_key_id, response_id, candidate_id, model)
        else {
            return;
        };
        let calls: Vec<_> = responses_output_call_ids(response)
            .filter(|id| !id.trim().is_empty() && id.len() <= 256)
            .take(1_024)
            .collect();
        let mut ownership = crate::poison::mutex(&self.continuation_state.routes);
        if calls.is_empty() && ownership.get(&scope, now_ms).is_none() {
            return;
        }
        // A reused response ID replaces its call set instead of accumulating
        // stale permissions from an older response with the same identifier.
        let mut digest = Sha256::new();
        for call_id in &calls {
            digest.update((call_id.len() as u64).to_be_bytes());
            digest.update(call_id.as_bytes());
        }
        let generation = hex::encode(digest.finalize());
        ownership.bind(scope.clone(), generation.clone(), now_ms);
        for call_id in calls {
            let key = response_tool_ownership_key(&scope, &generation, call_id);
            ownership.bind(key, "observed", now_ms);
        }
    }

    pub(super) fn continuation_route_fingerprint(&self, route: &ExecutorRoute) -> Option<String> {
        if route.account_id.is_none() {
            let url = self.source_route_endpoint(route, false)?;
            self.route_fingerprint_at(route, &url)
        } else {
            self.route_fingerprint_at(route, &route.upstream_url)
        }
    }

    fn route_fingerprint_at(&self, route: &ExecutorRoute, url: &url::Url) -> Option<String> {
        let mut digest = Sha256::new();
        for part in [
            route.candidate_id.as_bytes(),
            route.source_model.as_bytes(),
            url.as_str().as_bytes(),
            route.adapter.route_suffix(route.client_wire_api).as_bytes(),
        ] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part);
        }
        if route.account_id.is_none() {
            let authorization = self
                .prepare_source_authorization(&route.candidate_id, route.binding_key())
                .ok()?;
            digest.update(authorization.header_name.as_str().as_bytes());
            let source = self.source_state.candidate(&route.candidate_id)?;
            if let (Some(provider), Some(revision)) =
                (source.connector.partner(), source.authorization_revision)
            {
                // A token refresh is not a replacement grant. Keep static
                // credentials and unversioned legacy sources credential-bound.
                digest.update(b"\0partner-grant-v1\0");
                digest.update(provider.name().as_bytes());
                digest.update(revision.0);
            } else {
                digest.update(authorization.authorization.as_bytes());
            }
        }
        Some(hex::encode(digest.finalize()))
    }

    pub(crate) fn message_thread_owner(&self, reference: &str, now_ms: u64) -> Option<String> {
        let _ordered = super::turn::lock_keys(std::iter::once(reference));
        self.thread_binding(reference, now_ms)
            .ok()?
            .filter(|owner| owner != "collision")
    }

    // A missing or unreadable durable record never falls back to an old
    // graph's cached permission. The RAM-only host uses its usual route cache.
    fn thread_binding(&self, reference: &str, now_ms: u64) -> Result<Option<String>, ()> {
        if let Some(store) = &self.response_affinity_store {
            let Some(row) = store.find(reference, now_ms).map_err(|_| ())? else {
                return Ok(None);
            };
            if row.key != reference
                || row.expires_at_ms <= now_ms
                || row.expires_at_ms
                    > now_ms.saturating_add(crate::protocol::message_threads::TTL_MS)
            {
                return Err(());
            }
            return Ok(Some(row.candidate_id));
        }
        Ok(crate::poison::mutex(&self.continuation_state.routes)
            .get_with_expiry(reference, now_ms)
            .map(|(owner, _)| owner.to_owned()))
    }

    pub(crate) fn message_thread_route_matches(
        &self,
        route: &ExecutorRoute,
        owner: &str,
    ) -> AdapterResult<bool> {
        let Some(thread) = &route.message_thread else {
            return Ok(false);
        };
        let Some(fingerprint) = self.route_fingerprint_at(route, &route.upstream_url) else {
            return Ok(false);
        };
        thread.check_binding(owner, &fingerprint)
    }

    pub(crate) fn recheck_message_thread(
        &self,
        route: &ExecutorRoute,
        previous: &str,
        now_ms: u64,
    ) -> AdapterResult<()> {
        let missing = || AdapterError::message_thread_unavailable(true);
        let owner = self
            .message_thread_owner(previous, now_ms)
            .ok_or_else(missing)?;
        self.message_thread_route_matches(route, &owner)?
            .then_some(())
            .ok_or_else(missing)
    }

    pub(crate) fn bind_message_thread_response(
        &self,
        route: &ExecutorRoute,
        response_id: &str,
        now_ms: u64,
    ) {
        use crate::protocol::message_threads::TTL_MS;

        let Some(thread) = &route.message_thread else {
            return;
        };
        let Some(reference) = thread.reference(response_id) else {
            return;
        };
        if thread.previous() == Some(reference.as_str()) {
            return;
        }
        let Some(fingerprint) = self.route_fingerprint_at(route, &route.upstream_url) else {
            return;
        };
        let binding = thread.binding(&fingerprint);
        let _ordered = super::turn::lock_keys(std::iter::once(reference.as_str()));
        let owner = match self.thread_binding(&reference, now_ms) {
            Ok(None) => binding,
            Ok(Some(owner)) if owner == binding => return,
            // Two services can issue the same ID. Poison both, even after restart.
            Ok(Some(_)) | Err(()) => "collision".to_owned(),
        };
        if let Some(store) = &self.response_affinity_store {
            let row = crate::ResponseAffinityBinding {
                key: reference,
                candidate_id: owner,
                expires_at_ms: now_ms.saturating_add(TTL_MS),
            };
            if store.upsert(&row).is_err() {
                let _ = store.delete(&row.key);
            }
        } else {
            crate::poison::mutex(&self.continuation_state.routes)
                .bind_for(reference, owner, now_ms, TTL_MS);
        }
    }

    fn route_affinity(&self, key: &str, now_ms: u64) -> Option<String> {
        let key = format!("route:{key}");
        let cached = crate::poison::mutex(&self.continuation_state.routes)
            .get(&key, now_ms)
            .map(str::to_owned);
        if cached.is_some() {
            return cached;
        }
        let binding = self
            .response_affinity_store
            .as_ref()?
            .find(&key, now_ms)
            .ok()??;
        let fingerprint = binding.candidate_id.clone();
        crate::poison::mutex(&self.continuation_state.routes).restore(
            key,
            binding.candidate_id,
            binding.expires_at_ms,
            now_ms,
        );
        Some(fingerprint)
    }

    pub(crate) fn bind_response_route_affinity(
        &self,
        response_id: Option<&str>,
        route: &ExecutorRoute,
        now_ms: u64,
    ) {
        self.bind_turn_affinity("", [], response_id, route, now_ms, None);
    }

    pub(crate) fn bind_tool_call_route_affinity(
        &self,
        local_key_id: &str,
        call_id: &str,
        route: &ExecutorRoute,
        now_ms: u64,
    ) {
        self.bind_turn_affinity(local_key_id, [call_id], None, route, now_ms, None);
    }

    pub(crate) fn save_adapter_response_for_route(
        &self,
        local_key_id: &str,
        route: &ExecutorRoute,
        response: &crate::TranslatedResponse,
        now_ms: u64,
    ) {
        if crate::protocol::completion::ResponseCompletion::from_body(&response.response_body)
            != crate::protocol::completion::ResponseCompletion::Completed
        {
            return;
        }
        if !response.continuation.is_reusable() {
            // A stateless partner interaction can replay a complete tool
            // transcript within an explicit dialog, never by interaction ID.
            if route.client_wire_api == WireApi::GeminiInteractions
                && route.account_id.is_none()
                && self
                    .source_state
                    .candidate(&route.candidate_id)
                    .is_some_and(|s| s.connector.partner().is_some())
                && let Some(owner) = self.adapter_owner(route, local_key_id, None)
                && let Some(state) = response.continuation.interaction_tool_replay()
                && let Some(history) = state.history_key()
                && let Ok(reference) =
                    crate::protocol::interactions::reference(local_key_id, history)
            {
                // Keep conflicting attempts distinguishable for alias lookup.
                let attempt = hex::encode(Sha256::digest(response.response_id.as_bytes()));
                crate::poison::mutex(&self.continuation_state.adapters).insert(
                    &owner,
                    &attempt,
                    &route.candidate_id,
                    state,
                    now_ms,
                );
                self.bind_response_route_affinity(Some(&reference), route, now_ms);
            }
            return;
        }
        let reference = matches!(
            route.client_wire_api,
            WireApi::Responses | WireApi::GeminiInteractions
        )
        .then_some(response.response_id.as_str());
        if let Some(owner) = self.adapter_owner(route, local_key_id, reference) {
            // Keep distinct attempts distinct: conflicting native signatures
            // for one portable history must be ambiguous, not first-wins.
            let storage_key = if owner == local_key_id {
                response.continuation.storage_key(&response.response_id)
            } else {
                &response.response_id
            };
            crate::poison::mutex(&self.continuation_state.adapters).insert(
                &owner,
                storage_key,
                &route.candidate_id,
                response.continuation.clone(),
                now_ms,
            );
        }
        // Ownership must survive a bounded store declining to keep history.
        if route.client_wire_api == WireApi::GeminiInteractions {
            for id in std::iter::once(response.response_id.as_str())
                .chain(response.continuation.history_key())
            {
                if let Ok(reference) = crate::protocol::interactions::reference(local_key_id, id) {
                    self.bind_response_route_affinity(Some(&reference), route, now_ms);
                }
            }
            return;
        }
        self.bind_response_route_affinity(Some(&response.response_id), route, now_ms);
        self.bind_response_tool_ownership(
            local_key_id,
            &route.candidate_id,
            &route.source_model,
            &response.response_body,
            now_ms,
        );
        if let Some(key) = response.continuation.history_key() {
            self.bind_response_route_affinity(Some(key), route, now_ms);
        }
        for call_id in responses_output_call_ids(&response.response_body) {
            self.bind_tool_call_route_affinity(local_key_id, call_id, route, now_ms);
        }
    }

    pub(crate) fn validate_continuation_route(
        &self,
        route: &ExecutorRoute,
        local_key_id: &str,
        request: &Value,
        now_ms: u64,
    ) -> AdapterResult<()> {
        self.continuation_validator(local_key_id, request, now_ms)(route)
    }

    pub(crate) fn continuation_validator<'a>(
        &'a self,
        local_key_id: &'a str,
        request: &'a Value,
        now_ms: u64,
    ) -> impl FnMut(&ExecutorRoute) -> AdapterResult<()> + 'a {
        let mut checks = HistoryChecks::default();
        move |route| self.validate_route_history(route, local_key_id, request, now_ms, &mut checks)
    }

    fn validate_route_history<'a>(
        &self,
        route: &ExecutorRoute,
        local_key_id: &str,
        request: &'a Value,
        now_ms: u64,
        checks: &mut HistoryChecks<'a>,
    ) -> AdapterResult<()> {
        let fingerprint = self
            .continuation_route_fingerprint(route)
            .ok_or_else(|| AdapterError::mismatch(Mismatch::RouteFingerprintUnavailable))?;
        if route.client_wire_api == WireApi::Gemini
            && let Some(reference) = checks
                .gemini
                .get_or_init(|| crate::gateway::gemini_request_reference(local_key_id, request))
                .as_ref()
                .map_err(|_| AdapterError::continuation_mismatch())?
        {
            let key = self
                .response_affinity_key(Some(reference))
                .ok_or_else(AdapterError::continuation_missing)?;
            match self.route_affinity(&key, now_ms) {
                Some(owner) if route.adapter.is_passthrough() && owner == fingerprint => {}
                Some(_) => return Err(AdapterError::continuation_mismatch()),
                None => return Err(AdapterError::continuation_missing()),
            }
        }
        if route.client_wire_api == WireApi::GeminiInteractions
            && let Some(resume) =
                crate::protocol::interactions::resume_reference(local_key_id, request)
                    .map_err(|_| AdapterError::continuation_mismatch())?
        {
            if !route.adapter.is_passthrough() {
                return Err(AdapterError::continuation_mismatch());
            }
            let key = self
                .response_affinity_key(Some(&resume))
                .ok_or_else(AdapterError::continuation_missing)?;
            match self.route_affinity(&key, now_ms) {
                Some(owner) if owner == fingerprint => {}
                Some(_) => return Err(AdapterError::continuation_mismatch()),
                None => return Err(AdapterError::continuation_missing()),
            }
        }
        if route.client_wire_api == WireApi::GeminiInteractions
            && let Some(previous) = crate::protocol::interactions::previous_id(request)
                .map_err(|_| AdapterError::continuation_mismatch())?
        {
            let reference = crate::protocol::interactions::reference(local_key_id, previous)
                .map_err(|_| AdapterError::continuation_mismatch())?;
            let key = self
                .response_affinity_key(Some(&reference))
                .ok_or_else(AdapterError::continuation_missing)?;
            return match self.route_affinity(&key, now_ms) {
                // Call IDs are not globally unique. The predecessor owns this
                // turn; another response's call affinity cannot override it.
                Some(owner) if owner == fingerprint => Ok(()),
                Some(_) => Err(AdapterError::continuation_mismatch()),
                None => Err(AdapterError::continuation_missing()),
            };
        } else if route.client_wire_api == WireApi::GeminiInteractions
            && request.get("input").is_some_and(Value::is_array)
            && let Ok(Some(history)) = crate::protocol::portable_history_key(
                route.client_wire_api,
                request,
                &route.source_model,
            )
            && let Ok(reference) = crate::protocol::interactions::reference(local_key_id, &history)
        {
            self.validate_adapter_history_route(route, &reference, now_ms)?;
        }
        let previous = previous_response_id(request);
        let mut predecessor_route_validated = false;
        if route.client_wire_api == WireApi::Responses
            && let Some(previous) = previous
        {
            let key = self
                .response_affinity_key(Some(previous))
                .expect("nonempty id");
            if let Some(owner) = self.route_affinity(&key, now_ms) {
                if owner != fingerprint {
                    return Err(AdapterError::mismatch(Mismatch::PreviousResponseRoute));
                }
                predecessor_route_validated = true;
            } else if previous.starts_with("resp_bridge_")
                || previous.starts_with("gemini_bridge_")
                || previous.starts_with("chat_bridge_")
            {
                let owner = self
                    .adapter_owner(route, local_key_id, Some(previous))
                    .ok_or_else(AdapterError::continuation_missing)?;
                let state = self.load_adapter_continuation_state(
                    &owner,
                    previous,
                    &route.candidate_id,
                    now_ms,
                )?;
                if state.upstream_wire_api()
                    != route
                        .adapter
                        .upstream_protocol(route.client_wire_api)
                        .wire_api()
                {
                    return Err(AdapterError::mismatch(Mismatch::BridgeProtocol));
                }
            } else if self
                .source_state
                .candidate(&route.candidate_id)
                .is_some_and(|source| {
                    source.offers_other_upstream(
                        route.adapter.upstream_protocol(route.client_wire_api),
                    )
                })
            {
                // Legacy opaque IDs on multi-endpoint sources have no
                // exact owner metadata. They cannot follow a preference.
                return Err(AdapterError::continuation_missing());
            }
        }
        if route.adapter.is_passthrough()
            && route.client_wire_api == WireApi::Responses
            && previous.is_none()
            && request.get("input").is_some_and(Value::is_array)
            && let Some(history_key) = checks
                .responses_keys
                .entry(route.source_model.clone())
                .or_insert_with_key(|model| {
                    crate::protocol::portable_history_key(WireApi::Responses, request, model)
                        .ok()
                        .flatten()
                })
                .as_deref()
        {
            // A newly advertised native endpoint cannot take over the full
            // history of a locally retained converted turn. Unrecognized native
            // history remains the native endpoint's contract, not a conversion.
            self.validate_adapter_history_route(route, history_key, now_ms)?;
        }
        let mut restored_pairs: Option<HashSet<String>> = None;
        for &call_id in checks.unpaired(request, route.client_wire_api) {
            let Some(owner) = self
                .tool_call_affinity_key(local_key_id, call_id)
                .and_then(|key| self.route_affinity(&key, now_ms))
            else {
                continue;
            };
            if owner == fingerprint {
                continue;
            }
            if predecessor_route_validated
                && previous
                    .and_then(|previous| {
                        response_tool_ownership_scope(
                            local_key_id,
                            previous,
                            &route.candidate_id,
                            &route.source_model,
                        )
                    })
                    .is_some_and(|scope| {
                        let mut ownership = crate::poison::mutex(&self.continuation_state.routes);
                        let key = ownership.get(&scope, now_ms).map(|generation| {
                            response_tool_ownership_key(&scope, generation, call_id)
                        });
                        key.is_some_and(|key| ownership.get(&key, now_ms).is_some())
                    })
            {
                continue;
            }
            // A conflicting hint cannot overrule an owned predecessor if its
            // retained history proves the call/result pair.
            let restored_pairs = restored_pairs.get_or_insert_with(|| {
                if !predecessor_route_validated {
                    return HashSet::new();
                }
                self.materialize_native_responses_request(
                    local_key_id,
                    &route.candidate_id,
                    request,
                    &route.source_model,
                    false,
                    now_ms,
                )
                .ok()
                .flatten()
                .map(|replayed| {
                    let calls =
                        request_call_ids(&replayed, WireApi::Responses).collect::<HashSet<_>>();
                    request_result_ids(&replayed, WireApi::Responses)
                        .filter(|id| calls.contains(id))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
            });
            if !restored_pairs.contains(call_id) {
                return Err(AdapterError::mismatch(Mismatch::ToolResultRoute));
            }
        }
        Ok(())
    }

    pub(crate) fn validate_adapter_history_route(
        &self,
        route: &ExecutorRoute,
        history_key: &str,
        now_ms: u64,
    ) -> AdapterResult<()> {
        let key = self
            .response_affinity_key(Some(history_key))
            .ok_or_else(AdapterError::continuation_mismatch)?;
        if let Some(owner) = self.route_affinity(&key, now_ms)
            && self.continuation_route_fingerprint(route).as_deref() != Some(&owner)
        {
            return Err(AdapterError::mismatch(Mismatch::HistoryRoute));
        }
        Ok(())
    }

    /// A preference edit cannot move a retained continuation to another wire
    /// protocol. This uses the existing bounded ownership store, never a model
    /// name, user-agent, or an unverified client-supplied protocol hint.
    pub(crate) fn has_retained_continuation_route(
        &self,
        route: &ExecutorRoute,
        local_key_id: &str,
        request: &Value,
        now_ms: u64,
    ) -> bool {
        let Some(fingerprint) = self.continuation_route_fingerprint(route) else {
            return false;
        };
        let owns = |reference: &str| {
            self.response_affinity_key(Some(reference))
                .and_then(|key| self.route_affinity(&key, now_ms))
                .is_some_and(|owner| owner == fingerprint)
        };
        if route.client_wire_api == WireApi::Responses
            && previous_response_id(request).is_some_and(owns)
        {
            return true;
        }
        if route.client_wire_api == WireApi::GeminiInteractions {
            let reference = crate::protocol::interactions::previous_id(request)
                .ok()
                .flatten()
                .map(str::to_owned)
                .or_else(|| {
                    crate::protocol::portable_history_key(
                        route.client_wire_api,
                        request,
                        &route.source_model,
                    )
                    .ok()
                    .flatten()
                })
                .and_then(|id| crate::protocol::interactions::reference(local_key_id, &id).ok());
            if reference.as_deref().is_some_and(owns) {
                return true;
            }
        }
        if let Ok(Some(history)) = crate::protocol::portable_history_key(
            route.client_wire_api,
            request,
            &route.source_model,
        ) && owns(&history)
        {
            return true;
        }
        request_result_ids(request, route.client_wire_api).any(|call_id| {
            self.tool_call_affinity_key(local_key_id, call_id)
                .and_then(|key| self.route_affinity(&key, now_ms))
                .is_some_and(|owner| owner == fingerprint)
        })
    }
}

fn response_tool_ownership_scope(
    local_key_id: &str,
    response_id: &str,
    candidate_id: &str,
    model: &str,
) -> Option<String> {
    if local_key_id.is_empty() || response_id.trim().is_empty() {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"relay-response-tools-v1");
    for part in [local_key_id, response_id, candidate_id, model] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    Some(format!("response-tools:{}", hex::encode(digest.finalize())))
}

fn response_tool_ownership_key(scope: &str, generation: &str, call_id: &str) -> String {
    let mut digest = Sha256::new();
    for part in [scope, generation, call_id] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    format!("response-tool:{}", hex::encode(digest.finalize()))
}
