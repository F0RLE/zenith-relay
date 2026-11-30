use super::super::{ExecutorRoute, GatewayFailure, now_ms};
use crate::GatewayRuntime;
use crate::error_codes;
use crate::gateway::continuation;
use crate::gateway::errors::responses_tool_call_links_rejected;
use crate::gateway::execution::{AttemptRepairs, HistoryStream};
use crate::protocol::previous_response_id;
use serde_json::Value;

impl super::ClientRequest {
    pub(in crate::gateway::websocket) fn yield_response_owner(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
    ) -> bool {
        if continuation::prepare_response_owner_change(
            runtime,
            local_key_id,
            &mut self.request_body,
            &self.resolved_model,
            self.requires_affinity_owner,
            now_ms(),
        ) {
            self.clear_materialized_owner();
            true
        } else {
            false
        }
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
    ) -> Result<bool, GatewayFailure> {
        let restored = self.materialize_native_history(
            runtime,
            local_key_id,
            owner_candidate_id,
            owner_model,
        )?;
        if restored {
            self.clear_materialized_owner();
        }
        Ok(restored)
    }

    fn materialize_native_history(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        owner_candidate_id: &str,
        owner_model: &str,
    ) -> Result<bool, GatewayFailure> {
        self.request_body = match runtime.materialize_native_responses_request(
            local_key_id,
            owner_candidate_id,
            &self.request_body,
            owner_model,
            true,
            now_ms(),
        ) {
            Ok(Some(materialized)) => materialized,
            Ok(None) => return Ok(false),
            Err(error) if error.code() == error_codes::ADAPTER_CONTINUATION_MISMATCH => {
                return Ok(false);
            }
            Err(_) => {
                return Err(GatewayFailure::invalid_request(
                    "native continuation state is invalid",
                ));
            }
        };
        Ok(true)
    }

    pub(in crate::gateway::websocket) fn replay_missing_response(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        route: &ExecutorRoute,
        attempted: &mut bool,
    ) -> Result<bool, GatewayFailure> {
        if *attempted || !self.requires_affinity_owner {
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
        if !self.materialize_native_history(
            runtime,
            local_key_id,
            &route.candidate_id,
            &route.source_model,
        )? {
            return Ok(false);
        }
        // Materialized history on a fresh socket retains the original owner,
        // including under Manual rotation.
        continuation::retain_materialized_continuation_owner(
            &mut self.requires_affinity_owner,
            &mut self.has_unpaired_tool_output,
        );
        Ok(true)
    }

    pub(in crate::gateway::websocket) fn has_previous_response_id(&self) -> bool {
        self.previous_response_id().is_some()
    }

    pub(in crate::gateway::websocket) fn previous_response_id(&self) -> Option<&str> {
        previous_response_id(&self.request_body)
    }

    pub(in crate::gateway::websocket) const fn has_unpaired_tool_output(&self) -> bool {
        self.has_unpaired_tool_output
    }

    pub(in crate::gateway::websocket) fn drop_previous_response_id(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
    ) -> bool {
        if continuation::drop_materialized_previous_response_id(
            runtime,
            local_key_id,
            &mut self.request_body,
            &self.resolved_model,
            now_ms(),
        ) {
            self.clear_materialized_owner();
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
        self.clear_materialized_owner();
        true
    }

    fn clear_materialized_owner(&mut self) {
        continuation::clear_materialized_continuation(
            &mut self.response_affinity_key,
            &mut self.requires_affinity_owner,
            &mut self.has_unpaired_tool_output,
        );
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
        upstream_error: &[u8],
    ) -> bool {
        repairs.repair_legacy_tool_links(
            &mut self.request_body,
            || responses_tool_call_links_rejected(upstream_error),
            &mut self.has_unpaired_tool_output,
            &mut self.requires_affinity_owner,
        )
    }
}
