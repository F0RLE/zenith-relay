use super::super::{AuthenticatedKey, ExecutorRoute, GatewayFailure, WEBSOCKET_PROTOCOLS, now_ms};
use crate::GatewayRuntime;
use crate::error_codes;
use crate::gateway::continuation::drop_materialized_previous_response_id;
use crate::gateway::errors::RejectionBody;
use crate::gateway::execution::{AttemptRepairs, HistoryStream};
use crate::protocol::{NativeReplayOrigin, previous_response_id};
use serde_json::Value;
use std::collections::HashSet;

impl super::ClientRequest {
    pub(in crate::gateway::websocket) fn try_quota_handoff(
        &mut self,
        runtime: &GatewayRuntime,
        key: &AuthenticatedKey,
        tried: &HashSet<String>,
        repairs: &mut AttemptRepairs,
    ) {
        repairs.try_quota_handoff(
            runtime,
            crate::runtime::AdmissionRoute::text(
                key,
                &self.resolved_model,
                WEBSOCKET_PROTOCOLS,
                tried,
                None,
            ),
            self.prompt_affinity_key.as_deref(),
            &self.budget,
            &mut self.ownership,
            &mut self.request_body,
        );
    }

    pub(in crate::gateway::websocket) fn yield_response_owner(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
    ) -> bool {
        self.ownership.release_for_handoff(
            runtime,
            local_key_id,
            &mut self.request_body,
            &self.resolved_model,
            now_ms(),
        )
    }

    pub(in crate::gateway::websocket) fn native_replay_request(&self) -> &Value {
        &self.request_body
    }

    /// Replace an owner-bound opaque continuation with materialized native
    /// history before selecting a replacement candidate.
    pub(in crate::gateway::websocket) fn replay_native_continuation(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        owner_candidate_id: &str,
        owner_model: &str,
    ) -> Result<Option<NativeReplayOrigin>, GatewayFailure> {
        let restored = self.materialize_native_history(
            runtime,
            local_key_id,
            owner_candidate_id,
            owner_model,
        )?;
        if restored.is_some() {
            self.ownership.clear_materialized();
        }
        Ok(restored)
    }

    fn materialize_native_history(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        owner_candidate_id: &str,
        owner_model: &str,
    ) -> Result<Option<NativeReplayOrigin>, GatewayFailure> {
        let (body, origin) = match runtime.materialize_native_with_origin(
            local_key_id,
            owner_candidate_id,
            &self.request_body,
            owner_model,
            true,
            now_ms(),
        ) {
            Ok(Some(materialized)) => materialized,
            Ok(None) => return Ok(None),
            Err(error) if error.code() == error_codes::ADAPTER_CONTINUATION_MISMATCH => {
                return Ok(None);
            }
            Err(_) => {
                return Err(GatewayFailure::invalid_request(
                    "native continuation state is invalid",
                ));
            }
        };
        self.request_body = body;
        Ok(Some(origin))
    }

    pub(in crate::gateway::websocket) fn replay_missing_response(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        route: &ExecutorRoute,
        attempted: &mut bool,
    ) -> Result<bool, GatewayFailure> {
        if *attempted || !self.ownership.requires_owner {
            return Ok(false);
        }
        if !self.materialize_connection_continuation(runtime, local_key_id, route)? {
            return Ok(false);
        }
        *attempted = true;
        Ok(true)
    }

    pub(in crate::gateway::websocket) fn materialize_connection_continuation(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        route: &ExecutorRoute,
    ) -> Result<bool, GatewayFailure> {
        if self
            .materialize_native_history(
                runtime,
                local_key_id,
                &route.candidate_id,
                &route.source_model,
            )?
            .is_none()
        {
            return Ok(false);
        }
        // Materialized history on a fresh socket retains the original owner,
        // including under Manual rotation.
        self.ownership.retain_materialized_owner();
        Ok(true)
    }

    pub(in crate::gateway::websocket) fn has_previous_response_id(&self) -> bool {
        self.previous_response_id().is_some()
    }

    pub(in crate::gateway::websocket) fn previous_response_id(&self) -> Option<&str> {
        previous_response_id(&self.request_body)
    }

    pub(in crate::gateway::websocket) fn drop_previous_response_id(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
    ) -> bool {
        if drop_materialized_previous_response_id(
            runtime,
            local_key_id,
            &mut self.request_body,
            &self.resolved_model,
            now_ms(),
        ) {
            self.ownership.clear_materialized();
            true
        } else {
            false
        }
    }

    pub(in crate::gateway::websocket) fn recover_stale_tool_history(
        &mut self,
        repairs: &mut AttemptRepairs,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        upstream_error: &[u8],
    ) -> bool {
        if !repairs.recover_stale_tool_history(
            runtime,
            local_key_id,
            &mut self.request_body,
            &self.resolved_model,
            upstream_error,
            HistoryStream::WebSocket,
        ) {
            return false;
        }
        self.ownership.clear_materialized();
        true
    }

    pub(in crate::gateway::websocket) fn repair_item_ids(
        &mut self,
        repairs: &mut AttemptRepairs,
        upstream_error: &[u8],
    ) -> bool {
        repairs.repair_item_ids(&mut self.request_body, upstream_error)
    }

    pub(in crate::gateway::websocket) fn repair_legacy_tool_links(
        &mut self,
        repairs: &mut AttemptRepairs,
        upstream_error: &RejectionBody<'_>,
    ) -> bool {
        repairs.repair_legacy_tool_links(
            &mut self.request_body,
            || upstream_error.tool_rejection().links_rejected,
            &mut self.ownership,
        )
    }
}
