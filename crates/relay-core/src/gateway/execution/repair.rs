use super::super::{
    continuation::recover_stale_tool_history,
    errors::ResponsesItemId,
    now_ms,
    request::{has_unpaired_responses_output, repair_legacy_responses_call_ids},
};
use crate::protocol::{
    previous_response_id, remove_item_prefixed_message_ids, repair_call_prefixed_function_item_ids,
    repair_custom_tool_item_ids, repair_tool_search_item_ids,
};
use crate::runtime::{CandidateLease, GatewayRuntime};
use serde_json::Value;
use std::collections::HashSet;

/// One-shot repairs for a logical request, including transport handoffs.
#[derive(Clone, Default)]
pub(in crate::gateway) struct AttemptRepairs {
    pub(in crate::gateway) native_replay: bool,
    pub(super) function_item_id: bool,
    pub(super) custom_tool_item_id: bool,
    pub(super) tool_search_item_id: bool,
    pub(super) message_item_id: bool,
    pub(super) legacy_call_id: bool,
    pub(in crate::gateway) model_switch_reset: bool,
    pub(super) stale_tool_history: bool,
    pub(in crate::gateway) quota_yield: bool,
    pub(super) encrypted_context: bool,
    /// Temporary binding for a cleanup retry when there is no response ID.
    pub(super) encrypted_context_repair_key: Option<String>,
}

pub(in crate::gateway) enum HistoryStream {
    FromRequest,
    WebSocket,
}

impl AttemptRepairs {
    pub(in crate::gateway) fn repair_legacy_tool_links(
        &mut self,
        request: &mut Value,
        upstream_rejected_links: impl FnOnce() -> bool,
        has_unpaired_tool_output: &mut bool,
        requires_affinity_owner: &mut bool,
    ) -> bool {
        if !apply_once(&mut self.legacy_call_id, || {
            upstream_rejected_links() && repair_legacy_responses_call_ids(request)
        }) {
            return false;
        }
        *has_unpaired_tool_output = has_unpaired_responses_output(request);
        *requires_affinity_owner =
            previous_response_id(request).is_some() || *has_unpaired_tool_output;
        true
    }

    /// Repair at most one applicable namespace per upstream rejection.
    pub(in crate::gateway) fn repair_item_ids(
        &mut self,
        request: &mut Value,
        upstream_error: &[u8],
    ) -> bool {
        ResponsesItemId::rejected_in(upstream_error).any(|item| match item {
            ResponsesItemId::FunctionCall => apply_once(&mut self.function_item_id, || {
                repair_call_prefixed_function_item_ids(request)
            }),
            ResponsesItemId::CustomToolCall => apply_once(&mut self.custom_tool_item_id, || {
                repair_custom_tool_item_ids(request)
            }),
            ResponsesItemId::ToolSearchCall => apply_once(&mut self.tool_search_item_id, || {
                repair_tool_search_item_ids(request)
            }),
            ResponsesItemId::Message => apply_once(&mut self.message_item_id, || {
                remove_item_prefixed_message_ids(request)
            }),
        })
    }

    pub(in crate::gateway) fn recover_stale_tool_history(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        request: &mut Value,
        model: &str,
        upstream_error: &[u8],
        delivery: HistoryStream,
    ) -> bool {
        apply_once(&mut self.stale_tool_history, || {
            let stream = match delivery {
                HistoryStream::FromRequest => request.get("stream") == Some(&Value::Bool(true)),
                HistoryStream::WebSocket => true,
            };
            recover_stale_tool_history(
                runtime,
                local_key_id,
                request,
                model,
                now_ms(),
                stream,
                upstream_error,
            )
        })
    }

    pub(super) fn repair_encrypted_context(
        &mut self,
        request: &mut Value,
        upstream_error: &[u8],
    ) -> bool {
        apply_once(&mut self.encrypted_context, || {
            super::account::drop_rejected_encrypted_context(request, upstream_error)
        })
    }
}

fn apply_once(attempted: &mut bool, repair: impl FnOnce() -> bool) -> bool {
    if *attempted || !repair() {
        return false;
    }
    *attempted = true;
    true
}

/// Reopen the same member only after a confirmed pre-execution repair.
pub(in crate::gateway) fn settle_repaired_candidate(
    tried: &mut HashSet<String>,
    lease: &CandidateLease,
) {
    tried.remove(lease.candidate_id());
    lease.settle_rotation_repair(now_ms());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn item_id_repair_is_consumed_only_by_an_edit_and_preserves_tool_links() {
        let mut repairs = AttemptRepairs::default();
        let rejection = b"Invalid 'input[0].id': Expected an ID that begins with 'fc'.";
        let mut request = json!({"input": [
            {"type":"function_call","id":"fc_native","call_id":"call_test"},
            {"type":"function_call_output","call_id":"call_test","output":"result"}
        ]});
        assert!(!repairs.repair_item_ids(&mut request, rejection));

        request["input"][0]["id"] = json!("call_test");
        let legacy = request.clone();
        assert!(!repairs.repair_item_ids(&mut request, b"Invalid call_id"));
        assert_eq!(request, legacy);

        assert!(repairs.repair_item_ids(&mut request, rejection));
        assert_eq!(request["input"][0]["id"], "fc_call_test");
        assert_eq!(request["input"][0]["call_id"], "call_test");
        assert_eq!(request["input"][1], legacy["input"][1]);

        let mut request = legacy.clone();
        assert!(!repairs.repair_item_ids(&mut request, rejection));
        assert_eq!(request, legacy);
    }

    #[test]
    fn legacy_link_repair_keeps_previous_response_ownership_and_runs_once() {
        let mut repairs = AttemptRepairs::default();
        let legacy = json!({"previous_response_id":"resp_test","input":[
            {"type":"function_call","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","output":"result"}
        ]});
        let mut request = legacy.clone();
        let mut has_unpaired_tool_output = true;
        let mut requires_affinity_owner = true;
        assert!(!repairs.repair_legacy_tool_links(
            &mut request,
            || false,
            &mut has_unpaired_tool_output,
            &mut requires_affinity_owner,
        ));
        assert_eq!(request, legacy);
        assert!(has_unpaired_tool_output);
        assert!(requires_affinity_owner);

        assert!(repairs.repair_legacy_tool_links(
            &mut request,
            || true,
            &mut has_unpaired_tool_output,
            &mut requires_affinity_owner,
        ));
        let call_id = request["input"][0]["call_id"].as_str().unwrap();
        assert_eq!(request["input"][1]["call_id"], call_id);
        assert!(!has_unpaired_tool_output);
        assert!(requires_affinity_owner);

        let mut request = legacy.clone();
        let mut checked_again = false;
        assert!(!repairs.repair_legacy_tool_links(
            &mut request,
            || {
                checked_again = true;
                true
            },
            &mut has_unpaired_tool_output,
            &mut requires_affinity_owner,
        ));
        assert!(
            !checked_again,
            "a consumed repair must not check another rejection"
        );
        assert_eq!(request, legacy);
    }
}
