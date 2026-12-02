use crate::protocol::tool_links::response_call_ids;
use crate::runtime::ExecutorRoute;
use crate::{GatewayRuntime, WireApi};
use serde_json::Value;
use std::collections::BTreeSet;

/// Only call identities are retained here. Payloads and provider state remain
/// in the existing bounded conversation stores.
#[derive(Default)]
pub(in crate::gateway) struct ToolCallCapture {
    ids: BTreeSet<String>,
}

impl ToolCallCapture {
    pub(in crate::gateway) fn observe(&mut self, body: &Value, client: WireApi) {
        for id in response_call_ids(body, client) {
            if self.ids.len() >= 1_024 {
                break;
            }
            if !id.is_empty() && id.len() <= 512 {
                self.ids.insert(id.to_owned());
            }
        }
    }

    pub(in crate::gateway) fn bind(
        &self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        route: &ExecutorRoute,
        now_ms: u64,
    ) {
        for id in &self.ids {
            runtime.bind_tool_call_route_affinity(local_key_id, id, route, now_ms);
        }
    }
}
