use super::super::continuation::{ContinuationOwnership, drop_materialized_previous_response_id};
use super::super::errors::{AttemptFailure, PreservedUpstreamError, RejectionBody};
use super::super::now_ms;
use super::AttemptRepairs;
use crate::error_codes;
use crate::protocol::AdapterError;
use crate::{ErrorOrigin, GatewayRuntime};
use serde_json::Value;
use std::collections::HashSet;

/// Mutable facts owned by one logical request across its candidate attempts.
/// The request identity, shared budget and candidate lease retain their existing
/// owners; this state neither duplicates them nor grants another dispatch.
pub(super) struct AttemptState {
    pub(super) retry: RetryState,
    pub(super) continuation: ContinuationState,
}

pub(super) struct RetryState {
    pub(super) attempt: u16,
    pub(super) tried: HashSet<String>,
    // Local preparation failures are request-local, not provider health.
    // Cooldown recovery must not reopen a route that cannot prepare this input.
    pub(super) preparation_exclusions: HashSet<String>,
    pub(super) last_failure: Option<AttemptFailure>,
    pub(super) last_failure_origin: ErrorOrigin,
    pub(super) last_adapter_error: Option<AdapterError>,
    pub(super) last_preserved_upstream_error: Option<PreservedUpstreamError>,
    pub(super) window_expired: bool,
}

impl RetryState {
    pub(super) fn remember_failure(&mut self, failure: AttemptFailure, origin: ErrorOrigin) {
        self.last_failure = Some(failure);
        self.last_failure_origin = origin;
    }
}

#[derive(Clone, Default)]
pub(super) struct ContinuationState {
    pub(super) ownership: ContinuationOwnership,
    pub(super) confirmed_response_missing: bool,
    pub(super) repairs: AttemptRepairs,
}

pub(super) enum HistoryResetAffinity {
    Release,
    PreferOwner,
}

/// Recovery facts travel with a repaired request across an internal transport
/// handoff. Candidate exclusions stay transport-local; physical attempts remain
/// recorded under the request's shared budget and identity.
#[derive(Clone)]
pub(in crate::gateway) struct ContinuationRecovery {
    continuation: ContinuationState,
    allow_previous_response_reset: bool,
}

impl ContinuationRecovery {
    pub(in crate::gateway) fn new(
        ownership: ContinuationOwnership,
        repairs: AttemptRepairs,
        confirmed_response_missing: bool,
        allow_previous_response_reset: bool,
    ) -> Self {
        Self {
            continuation: ContinuationState {
                ownership,
                repairs,
                confirmed_response_missing,
            },
            allow_previous_response_reset,
        }
    }

    pub(super) fn into_state(self, attempt: u16) -> (AttemptState, bool) {
        (
            AttemptState::with_continuation(attempt, self.continuation),
            self.allow_previous_response_reset,
        )
    }
}

impl ContinuationState {
    /// Restore saved history once. When an owner rejected its own response ID,
    /// it stays preferred for the next reservation, but is no longer required.
    pub(super) fn reset_materialized_history(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        request: &mut Value,
        resolved_model: &str,
        affinity: HistoryResetAffinity,
    ) -> bool {
        if self.repairs.model_switch_reset
            || !drop_materialized_previous_response_id(
                runtime,
                local_key_id,
                request,
                resolved_model,
                now_ms(),
            )
        {
            return false;
        }
        self.repairs.model_switch_reset = true;
        self.ownership.requires_owner = false;
        if matches!(affinity, HistoryResetAffinity::Release) {
            self.ownership.affinity_key = None;
        }
        true
    }

    pub(super) fn repair_http_identifiers(
        &mut self,
        request: &mut Value,
        upstream_error: &RejectionBody<'_>,
        allow_legacy_links: bool,
    ) -> bool {
        self.repairs.repair_legacy_tool_links(
            request,
            || allow_legacy_links && upstream_error.tool_rejection().links_rejected,
            &mut self.ownership,
        ) || self
            .repairs
            .repair_item_ids(request, upstream_error.bytes())
    }

    pub(super) fn repair_encrypted_history(
        &mut self,
        runtime: &GatewayRuntime,
        request_id: &str,
        candidate_id: &str,
        request: &mut Value,
        category: &str,
        upstream_error: &[u8],
    ) -> bool {
        if category != error_codes::UPSTREAM_ENCRYPTED_CONTENT_INVALID
            || !self
                .repairs
                .repair_encrypted_context(request, upstream_error)
        {
            return false;
        }
        // A foreign history item may have no Relay response ID. Use a temporary
        // binding to reserve its cleanup retry on the rejecting account.
        if self.ownership.affinity_key.is_none()
            && self.repairs.encrypted_context_repair_key.is_none()
        {
            let repair_response_id = format!("relay-repair:{request_id}");
            if let Some(key) = runtime.bind_volatile_response_affinity(
                Some(&repair_response_id),
                candidate_id,
                request_id,
                now_ms(),
            ) {
                self.ownership.affinity_key = Some(key.clone());
                self.ownership.requires_owner = true;
                self.repairs.encrypted_context_repair_key = Some(key);
            }
        }
        true
    }

    pub(super) fn release_repair_owner(&mut self, runtime: &GatewayRuntime) {
        self.detach_repair_owner();
        if let Some(key) = self.repairs.encrypted_context_repair_key.take() {
            runtime.invalidate_response_affinity(Some(&key));
        }
    }

    /// Leave the temporary binding live long enough for the selected lease to
    /// validate ownership, but do not use it for later candidate selection.
    pub(super) fn detach_repair_owner(&mut self) {
        if self
            .repairs
            .encrypted_context_repair_key
            .as_deref()
            .is_some_and(|key| self.ownership.affinity_key.as_deref() == Some(key))
        {
            self.ownership.affinity_key = None;
            self.ownership.requires_owner = false;
        }
    }
}

impl AttemptState {
    pub(super) fn from_prepared(ownership: ContinuationOwnership) -> Self {
        Self::with_continuation(
            0,
            ContinuationState {
                ownership,
                ..Default::default()
            },
        )
    }

    fn with_continuation(attempt_offset: u16, continuation: ContinuationState) -> Self {
        Self {
            retry: RetryState {
                attempt: attempt_offset,
                tried: HashSet::new(),
                preparation_exclusions: HashSet::new(),
                last_failure: None,
                last_failure_origin: ErrorOrigin::Relay,
                last_adapter_error: None,
                last_preserved_upstream_error: None,
                window_expired: false,
            },
            continuation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_handoff_retains_consumed_repairs_and_continuation_owner() {
        let repairs = AttemptRepairs {
            native_replay: true,
            siwc_origin: Default::default(),
            function_item_id: true,
            custom_tool_item_id: true,
            tool_search_item_id: true,
            message_item_id: true,
            legacy_call_id: true,
            model_switch_reset: true,
            stale_tool_history: true,
            quota_yield_checked: true,
            encrypted_context: true,
            encrypted_context_repair_key: Some("synthetic-repair-owner".into()),
        };
        let ownership = ContinuationOwnership {
            affinity_key: Some("synthetic-response-owner".into()),
            requires_owner: true,
            has_unpaired_tool_output: true,
        };
        let recovery = ContinuationRecovery::new(ownership.clone(), repairs, true, false);
        let (state, allow_reset) = recovery.into_state(2);
        assert!(!allow_reset);
        assert_eq!(state.retry.attempt, 2);
        assert!(
            state.retry.tried.is_empty(),
            "transport exclusions do not exclude HTTP routes"
        );
        let continuation = state.continuation;
        assert_eq!(continuation.ownership, ownership);
        assert!(continuation.confirmed_response_missing);
        let repairs = continuation.repairs;
        assert!(repairs.native_replay);
        assert!(repairs.function_item_id);
        assert!(repairs.custom_tool_item_id);
        assert!(repairs.tool_search_item_id);
        assert!(repairs.message_item_id);
        assert!(repairs.legacy_call_id);
        assert!(repairs.model_switch_reset);
        assert!(repairs.stale_tool_history);
        assert!(repairs.quota_yield_checked);
        assert!(repairs.encrypted_context);
        assert_eq!(
            repairs.encrypted_context_repair_key.as_deref(),
            Some("synthetic-repair-owner")
        );
    }

    #[test]
    fn prepared_continuation_keeps_its_facts_and_initializes_one_retry_owner() {
        for (affinity, requires_owner, has_unpaired_tool_output) in [
            (None, false, false),
            (Some("response-owner"), false, false),
            (Some("response-owner"), true, false),
            (Some("response-owner"), true, true),
        ] {
            let ownership = ContinuationOwnership {
                affinity_key: affinity.map(str::to_owned),
                requires_owner,
                has_unpaired_tool_output,
            };
            let state = AttemptState::from_prepared(ownership.clone());
            assert_eq!(state.continuation.ownership, ownership);
            assert!(!state.continuation.confirmed_response_missing);
            assert_eq!(state.retry.attempt, 0);
            assert!(state.retry.tried.is_empty());
            assert!(state.retry.preparation_exclusions.is_empty());
            assert!(state.retry.last_failure.is_none());
            assert!(state.retry.last_adapter_error.is_none());
            assert!(state.retry.last_preserved_upstream_error.is_none());
            assert_eq!(state.retry.last_failure_origin, ErrorOrigin::Relay);
            assert!(!state.retry.window_expired);
            assert!(!state.continuation.repairs.legacy_call_id);
            assert!(!state.continuation.repairs.encrypted_context);
            assert!(
                state
                    .continuation
                    .repairs
                    .encrypted_context_repair_key
                    .is_none()
            );
        }
    }

    #[test]
    fn clearing_continuation_preserves_consumed_repairs_and_detached_lease_owner() {
        let mut state = AttemptState::from_prepared(ContinuationOwnership {
            affinity_key: Some("repair-owner".into()),
            requires_owner: true,
            has_unpaired_tool_output: true,
        });
        state.continuation.repairs.legacy_call_id = true;
        state.continuation.repairs.encrypted_context = true;
        state.continuation.repairs.encrypted_context_repair_key = Some("repair-owner".into());

        state.continuation.detach_repair_owner();
        assert!(state.continuation.ownership.affinity_key.is_none());
        assert!(!state.continuation.ownership.requires_owner);
        assert!(state.continuation.ownership.has_unpaired_tool_output);
        state.continuation.ownership.clear_materialized();
        assert_eq!(
            state.continuation.ownership,
            ContinuationOwnership::default()
        );
        assert!(state.continuation.repairs.legacy_call_id);
        assert!(state.continuation.repairs.encrypted_context);
        assert_eq!(
            state
                .continuation
                .repairs
                .encrypted_context_repair_key
                .as_deref(),
            Some("repair-owner")
        );
    }
}
