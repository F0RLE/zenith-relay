use super::*;
use crate::gateway::errors::{
    recoverable_response_affinity_miss, recoverable_response_model_switch,
};

#[derive(Default, PartialEq, Eq)]
pub(in crate::gateway::websocket) enum ConnectPhase {
    #[default]
    Select,
    Finish,
}

/// Moves with one logical request across handshake, live rejection and deferred retry.
pub(in crate::gateway::websocket) struct ConnectRecovery {
    pub(super) tried: HashSet<String>,
    pub(super) repairs: AttemptRepairs,
    pub(super) confirmed_response_missing: bool,
    pub(super) last_failure: Option<GatewayFailure>,
    pub(super) http_fallback_origin: Option<ErrorOrigin>,
    pub(in crate::gateway::websocket) allow_previous_response_reset: bool,
    pub(in crate::gateway::websocket) phase: ConnectPhase,
}

impl ConnectRecovery {
    pub(in crate::gateway::websocket) fn new(allow_previous_response_reset: bool) -> Self {
        Self {
            tried: HashSet::new(),
            repairs: AttemptRepairs::default(),
            confirmed_response_missing: false,
            last_failure: None,
            http_fallback_origin: None,
            allow_previous_response_reset,
            phase: ConnectPhase::Select,
        }
    }

    pub(in crate::gateway::websocket) fn reused(candidate_id: &str) -> Self {
        let mut state = Self::new(true);
        state.tried.insert(candidate_id.to_owned());
        state
    }

    pub(super) fn into_http_recovery(
        self,
        request: &ClientRequest,
    ) -> super::super::super::execution::ContinuationRecovery {
        super::super::super::execution::ContinuationRecovery::new(
            super::super::super::continuation::ContinuationState {
                response_affinity_key: request.response_affinity_key.clone(),
                requires_affinity_owner: request.requires_affinity_owner,
                has_unpaired_tool_output: request.has_unpaired_tool_output,
            },
            self.repairs,
            self.confirmed_response_missing,
            self.allow_previous_response_reset,
        )
    }

    pub(in crate::gateway::websocket) fn progress(&mut self) -> ConnectProgress<'_> {
        ConnectProgress {
            tried: &mut self.tried,
            repairs: &mut self.repairs,
            confirmed_response_missing: &mut self.confirmed_response_missing,
            last_failure: &mut self.last_failure,
            http_fallback_origin: &mut self.http_fallback_origin,
        }
    }
}

pub(super) enum ContinuationRepair {
    MissingParent,
    StaleToolHistory,
    ModelSwitch,
}

/// Repair decisions are shared by upgrade and pre-output rejections. Only the
/// caller knows whether the reservation was dispatched and needs settlement.
pub(super) struct ContinuationRejection<'a> {
    pub(super) status: StatusCode,
    pub(super) category: &'static str,
    pub(super) affinity_miss: bool,
    body: &'a [u8],
}

impl<'a> ContinuationRejection<'a> {
    pub(super) fn new(
        status: StatusCode,
        category: &'static str,
        body: &'a [u8],
        response_missing: bool,
        request: &ClientRequest,
    ) -> Self {
        Self {
            status,
            category,
            affinity_miss: recoverable_response_affinity_miss(
                status,
                request.has_previous_response_id(),
                response_missing,
            ),
            body,
        }
    }

    pub(super) fn try_repair(
        &self,
        scope: &mut ConnectScope<'_>,
        repairs: &mut AttemptRepairs,
    ) -> Result<Option<ContinuationRepair>, GatewayFailure> {
        let request = &mut *scope.request;
        let runtime = scope.runtime;
        let key_id = &scope.key.id;
        if self.affinity_miss
            && scope.response_affinity_hit
            && request.replay_missing_response(
                runtime,
                key_id,
                scope.route,
                &mut repairs.native_replay,
            )?
        {
            return Ok(Some(ContinuationRepair::MissingParent));
        }
        if !request.has_previous_response_id() {
            return Ok(None);
        }
        if request.recover_stale_tool_history(repairs, runtime, key_id, self.body) {
            return Ok(Some(ContinuationRepair::StaleToolHistory));
        }
        if !repairs.model_switch_reset
            && recoverable_response_model_switch(
                self.status,
                self.category,
                true,
                request.has_unpaired_tool_output(),
                self.body,
            )
            && request.drop_previous_response_id(runtime, key_id)
        {
            repairs.model_switch_reset = true;
            return Ok(Some(ContinuationRepair::ModelSwitch));
        }
        Ok(None)
    }

    pub(super) fn record_missing_parent(
        &self,
        scope: &ConnectScope<'_>,
        progress: &mut ConnectProgress<'_>,
    ) {
        debug_assert!(self.affinity_miss);
        *progress.confirmed_response_missing = true;
        scope
            .runtime
            .invalidate_response_affinity(scope.request.response_affinity_key.as_deref());
        super::telemetry::record_connect_affinity_miss(&scope.trace(), self.status);
    }
}
