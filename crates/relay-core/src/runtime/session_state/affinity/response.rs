use super::super::super::{AuthenticatedKey, GatewayRuntime, ResponseAffinityBinding};
use crate::protocol::tool_links::request_result_ids;
use crate::protocol::{NativeReplayOrigin, previous_response_id};
use crate::{AdapterResult, NativeResponsesReplayState, RESPONSE_AFFINITY_TTL_MS};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const VOLATILE_RESPONSE_PREFIX: &str = "volatile-response:";

type PublicOrigin<'a> = (
    &'a NativeReplayOrigin,
    Option<&'a crate::runtime::siwc_socket::PublicInputProof>,
);

impl GatewayRuntime {
    /// A portable transcript locates a turn *inside* an authorized dialog.
    /// Without a dialog, only a Relay-issued predecessor can address its
    /// own snapshot, never a history alias, cache key or installation ID.
    pub(super) fn adapter_owner(
        &self,
        route: &crate::runtime::ExecutorRoute,
        local_key_id: &str,
        predecessor: Option<&str>,
    ) -> Option<String> {
        if route.account_id.is_some() {
            return Some(local_key_id.to_owned());
        }
        let source = self.source_state.candidate(&route.candidate_id)?;
        if source.connector.partner().is_none() {
            return Some(local_key_id.to_owned());
        }
        let explicit = route
            .attempt
            .client_context_id
            .as_deref()
            .filter(|_| route.attempt.explicit_dialog);
        let dialog = explicit.or_else(|| predecessor.filter(|id| id.starts_with("resp_bridge_")));
        // Normalize the streaming path just as the durable route owner does.
        let endpoint = self.source_route_endpoint(route, false)?;
        let digest = crate::conversation::LogicalConversation::desktop(local_key_id, dialog)?
            .bind(
                &source.connector.id,
                source.authorization_revision,
                &route.source_model,
                endpoint.as_str(),
            )?
            .digest_for(endpoint.as_str())?;
        let kind = if explicit.is_some() { "dialog" } else { "id" };
        Some(format!(
            "partner-turn:{kind}:{:?}:{digest}",
            route.client_wire_api
        ))
    }

    pub(crate) fn load_adapter_continuation(
        &self,
        route: &crate::runtime::ExecutorRoute,
        local_key_id: &str,
        request: &Value,
        now_ms: u64,
    ) -> crate::AdapterResult<Option<crate::AdapterContinuationState>> {
        self.validate_continuation_route(route, local_key_id, request, now_ms)?;
        let Some(key) =
            route
                .adapter
                .continuation_key(route.client_wire_api, request, &route.source_model)?
        else {
            return Ok(None);
        };
        let explicit = match route.client_wire_api {
            crate::WireApi::Responses => previous_response_id(request).is_some(),
            crate::WireApi::GeminiInteractions => {
                crate::protocol::interactions::previous_id(request).is_ok_and(|id| id.is_some())
            }
            _ => false,
        };
        let state = self
            .adapter_owner(route, local_key_id, explicit.then_some(key.as_str()))
            .ok_or_else(crate::AdapterError::continuation_missing)
            .and_then(|owner| {
                self.load_adapter_continuation_state(&owner, &key, &route.candidate_id, now_ms)
            });
        match state {
            Ok(state)
                if state.upstream_wire_api()
                    == route
                        .adapter
                        .upstream_protocol(route.client_wire_api)
                        .wire_api() =>
            {
                self.validate_adapter_history_route(route, &key, now_ms)?;
                Ok(Some(state))
            }
            Ok(_) => Err(crate::AdapterError::mismatch(
                crate::usage::ContinuationMismatch::BridgeProtocol,
            )),
            Err(error) if error == crate::AdapterError::continuation_missing() => {
                // Chat codecs can encode a portable tool result without the
                // supplier's reasoning. Never silently do that for a grant.
                if (explicit
                    || request_result_ids(request, route.client_wire_api)
                        .next()
                        .is_some())
                    && self
                        .source_state
                        .candidate(&route.candidate_id)
                        .is_some_and(|source| source.connector.partner().is_some())
                {
                    return Err(crate::AdapterError::private_continuation_unavailable());
                }
                if explicit { Err(error) } else { Ok(None) }
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn load_adapter_continuation_state(
        &self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        now_ms: u64,
    ) -> crate::AdapterResult<crate::AdapterContinuationState> {
        crate::poison::mutex(&self.continuation_state.adapters).get(
            local_key_id,
            response_id,
            candidate_id,
            now_ms,
        )
    }

    pub(crate) fn load_native_responses_replay(
        &self,
        local_key_id: &str,
        response_id: &str,
        candidate_id: &str,
        now_ms: u64,
    ) -> Option<NativeResponsesReplayState> {
        crate::poison::mutex(&self.continuation_state.native_responses).get(
            local_key_id,
            response_id,
            candidate_id,
            now_ms,
        )
    }

    /// Build a complete request from the predecessor kept for this key and owner.
    /// No retained history is different from history that fails validation.
    pub(crate) fn materialize_native_responses_request(
        &self,
        local_key_id: &str,
        candidate_id: &str,
        request: &Value,
        model: &str,
        stream: bool,
        now_ms: u64,
    ) -> AdapterResult<Option<Value>> {
        self.materialize_native_with_origin(
            local_key_id,
            candidate_id,
            request,
            model,
            stream,
            now_ms,
        )
        .map(|materialized| materialized.map(|(request, _)| request))
    }

    pub(crate) fn materialize_native_with_origin(
        &self,
        local_key_id: &str,
        candidate_id: &str,
        request: &Value,
        model: &str,
        stream: bool,
        now_ms: u64,
    ) -> AdapterResult<Option<(Value, NativeReplayOrigin)>> {
        if previous_response_id(request).is_none() {
            return Ok(None);
        }
        match self.require_native_replay(local_key_id, candidate_id, request, model, stream, now_ms)
        {
            Ok(replay) => Ok(Some(replay)),
            Err(error) if error.native_replay_miss().is_some() => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn require_native_replay(
        &self,
        local_key_id: &str,
        candidate_id: &str,
        request: &Value,
        model: &str,
        stream: bool,
        now_ms: u64,
    ) -> AdapterResult<(Value, NativeReplayOrigin)> {
        let response_id =
            previous_response_id(request).ok_or_else(crate::AdapterError::continuation_missing)?;
        let replay = crate::poison::mutex(&self.continuation_state.native_responses).for_turn(
            local_key_id,
            response_id,
            candidate_id,
            model,
            now_ms,
        )?;
        let body = replay.replay_request(request, model, stream)?;
        Ok((body, replay.origin()))
    }

    /// Captures a completed native Responses turn as a bounded, materialized
    /// conversation. When the completed turn continues a previous response,
    /// fold the predecessor's replay state into it first. That keeps the
    /// next recovery independent of an opaque upstream response id, rather
    /// than retaining only the most recent user message.
    pub(crate) fn capture_native_responses_replay(
        &self,
        local_key_id: &str,
        candidate_id: &str,
        request: &Value,
        model: &str,
        upstream: &Value,
        now_ms: u64,
    ) {
        let _ = self.capture_native_turn(
            local_key_id,
            (candidate_id, None),
            request,
            model,
            upstream,
            now_ms,
        );
    }

    pub(crate) fn capture_native_replay_for_route(
        &self,
        local_key_id: &str,
        route: &crate::runtime::ExecutorRoute,
        request: &Value,
        model: &str,
        upstream: &Value,
        now_ms: u64,
    ) -> Option<crate::usage::NativeReplayPressure> {
        let origin = route
            .attempt
            .siwc_public_output
            .get()
            .map(|proof| (&route.attempt.siwc_origin, proof.as_deref()));
        self.capture_native_turn(
            local_key_id,
            (&route.candidate_id, origin),
            request,
            model,
            upstream,
            now_ms,
        )
    }

    fn capture_native_turn(
        &self,
        local_key_id: &str,
        (candidate_id, public_origin): (&str, Option<PublicOrigin<'_>>),
        request: &Value,
        model: &str,
        upstream: &Value,
        now_ms: u64,
    ) -> Option<crate::usage::NativeReplayPressure> {
        self.bind_response_tool_ownership(local_key_id, candidate_id, model, upstream, now_ms);
        let materialized_request = self
            .materialize_native_responses_request(
                local_key_id,
                candidate_id,
                request,
                model,
                request.get("stream") == Some(&Value::Bool(true)),
                now_ms,
            )
            .ok()
            .flatten();
        // A full request is already materialized. Borrow it instead of cloning
        // the complete history and tool catalog before copying replay input.
        let materialized_request = materialized_request.as_ref().unwrap_or(request);
        let (response_id, mut state) =
            NativeResponsesReplayState::from_response(materialized_request, model, upstream)?;
        state
            .restore_agent_messages(&self.agent_message_context(local_key_id))
            .ok()?;
        if let Some((origin, proof)) = public_origin {
            state.record_public_outputs(
                origin.snapshot().as_ref(),
                crate::runtime::siwc_socket::duplicate_turn,
            );
            if let Some(proof) = proof {
                state.record_verified_input(|model, input| proof.verified_slots(model, input));
            }
        }
        crate::NativeResponsesReplayStore::insert_shared(
            &self.continuation_state.native_responses,
            local_key_id,
            &response_id,
            candidate_id,
            state,
            now_ms,
        )
    }

    pub(crate) fn response_affinity_key(&self, response_id: Option<&str>) -> Option<String> {
        let response_id = response_id?.trim();
        if response_id.is_empty() {
            return None;
        }
        Some(hex::encode(Sha256::digest(
            format!("response\0{response_id}").as_bytes(),
        )))
    }

    pub(crate) fn tool_call_affinity_key(
        &self,
        local_key_id: &str,
        call_id: &str,
    ) -> Option<String> {
        let local_key_id = local_key_id.trim();
        let call_id = call_id.trim();
        if local_key_id.is_empty() || call_id.is_empty() || call_id.len() > 256 {
            return None;
        }
        Some(format!(
            "tool:{}",
            hex::encode(Sha256::digest(
                format!("tool\0{local_key_id}\0{call_id}").as_bytes(),
            ))
        ))
    }

    pub(crate) fn has_response_affinity_binding(&self, key: &str, now_ms: u64) -> bool {
        if self.lock_scheduler().has_response_affinity(key, now_ms) {
            return true;
        }
        self.response_affinity_store
            .as_ref()
            .and_then(|store| store.find(key, now_ms).ok().flatten())
            .is_some()
    }

    /// Returns the in-memory owner of a response continuation. This is used
    /// only to read the owner-scoped native replay state when that owner has
    /// left the active pool or was removed before the next turn arrives.
    pub(crate) fn response_affinity_candidate(&self, key: &str, now_ms: u64) -> Option<String> {
        self.lock_scheduler()
            .response_affinity_candidate(key, now_ms)
    }

    /// Unknown ownership and temporary unavailability must not reset a pinned turn.
    pub(crate) fn response_affinity_owner_lacks_route(
        &self,
        key: &AuthenticatedKey,
        affinity_key: Option<&str>,
        model: &str,
        allowed_protocols: &[crate::WireApi],
        now_ms: u64,
    ) -> bool {
        let Some(affinity_key) = affinity_key else {
            return false;
        };
        let scope = key.scope_snapshot();
        self.lock_scheduler()
            .response_affinity_owner_supports_route(
                affinity_key,
                model,
                allowed_protocols,
                &scope,
                now_ms,
            )
            == Some(false)
    }

    pub(crate) fn response_affinity_owner_supports_model(
        &self,
        affinity_key: &str,
        model: &str,
        allowed_protocols: &[crate::WireApi],
        now_ms: u64,
    ) -> Option<bool> {
        self.lock_scheduler()
            .response_affinity_owner_supports_model(affinity_key, model, allowed_protocols, now_ms)
    }

    /// Release an optional tool binding after its owner is no longer eligible
    /// or cannot carry the request. Callers must first establish
    /// that the input contains the full tool history and does not depend on an
    /// opaque response id.
    pub(crate) fn release_unroutable_response_affinity(
        &self,
        key: &AuthenticatedKey,
        affinity_key: &mut Option<String>,
        model: &str,
        allowed_protocols: &[crate::WireApi],
        excluded_candidates: &HashSet<String>,
        now_ms: u64,
    ) -> bool {
        let Some(affinity) = affinity_key.as_deref() else {
            return false;
        };
        let scope = key.scope_snapshot();
        if !self.lock_scheduler().soft_response_affinity_is_unroutable(
            affinity,
            model,
            allowed_protocols,
            &scope,
            excluded_candidates,
            now_ms,
        ) {
            return false;
        }
        // Other branches may still need this owner or its cached replay.
        // Only this self-contained request releases the routing constraint.
        *affinity_key = None;
        true
    }

    #[cfg(test)]
    pub(crate) fn bind_response_affinity(
        &self,
        response_id: Option<&str>,
        candidate_id: &str,
        now_ms: u64,
    ) {
        if let Some(key) = self.response_affinity_key(response_id) {
            self.bind_affinity_key(&key, candidate_id, now_ms);
        }
    }

    /// Keeps an incomplete Responses turn on its current live WebSocket
    /// without writing an ownership record to durable storage. A completed
    /// response uses `bind_response_affinity`; an incomplete one may only be
    /// continued while that same client connection remains alive.
    pub(crate) fn bind_volatile_response_affinity(
        &self,
        response_id: Option<&str>,
        candidate_id: &str,
        request_id: &str,
        now_ms: u64,
    ) -> Option<String> {
        let response_key = self.response_affinity_key(response_id)?;
        let key = format!("{VOLATILE_RESPONSE_PREFIX}{request_id}:{response_key}");
        self.lock_scheduler()
            .bind_response_affinity(key.clone(), candidate_id, now_ms)
            .then_some(key)
    }

    #[cfg(test)]
    pub(crate) fn bind_tool_call_affinity(
        &self,
        local_key_id: &str,
        call_id: &str,
        candidate_id: &str,
        now_ms: u64,
    ) {
        if let Some(key) = self.tool_call_affinity_key(local_key_id, call_id) {
            self.bind_affinity_key(&key, candidate_id, now_ms);
        }
    }

    #[cfg(test)]
    fn bind_affinity_key(&self, key: &str, candidate_id: &str, now_ms: u64) {
        if self
            .lock_scheduler()
            .bind_response_affinity(key.to_string(), candidate_id, now_ms)
        {
            self.persist_response_affinity(key, candidate_id, now_ms, None, None);
        }
    }

    pub(crate) fn invalidate_response_affinity(&self, key: Option<&str>) -> bool {
        key.is_some_and(|key| {
            let _ordered = self
                .response_affinity_store
                .as_ref()
                .map(|_| super::turn::lock_keys(std::iter::once(key)));
            let invalidated = self.lock_scheduler().invalidate_response_affinity(key);
            if invalidated {
                let route_key = format!("route:{key}");
                crate::poison::mutex(&self.continuation_state.routes).invalidate(&route_key);
                if let Some(store) = self.response_affinity_store.as_ref() {
                    let _ = store.delete(key);
                    let _ = store.delete(&route_key);
                }
            }
            invalidated
        })
    }

    pub(in crate::runtime) fn persist_response_affinity(
        &self,
        key: &str,
        candidate_id: &str,
        now_ms: u64,
        lease: Option<&crate::runtime::CandidateLease>,
        timing: Option<&mut Option<crate::usage::AffinityWriteTiming>>,
    ) {
        if key.starts_with(VOLATILE_RESPONSE_PREFIX) {
            return;
        }
        if let Some(store) = self.response_affinity_store.as_ref() {
            let _ordered = super::turn::lock_keys(std::iter::once(key));
            // A queued admission refresh must not resurrect an invalidated
            // binding or overwrite a more recent completion of the same ID.
            if let Some(lease) = lease {
                let Some((observed, revision)) = lease.response_owner.as_ref() else {
                    return;
                };
                if observed != key
                    || self
                        .lock_scheduler()
                        .response_affinity_binding(key, now_ms)
                        .is_none_or(|(owner, current)| {
                            owner != candidate_id || current != *revision
                        })
                {
                    return;
                }
            }
            store.write_observed(
                &ResponseAffinityBinding {
                    key: key.to_string(),
                    candidate_id: candidate_id.to_string(),
                    expires_at_ms: now_ms.saturating_add(RESPONSE_AFFINITY_TTL_MS),
                },
                timing,
            );
        }
    }
}
