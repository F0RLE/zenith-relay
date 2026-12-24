use super::{candidate_protocols, has_unpaired_responses_output, is_managed_codex_client};
use crate::protocol::foreign_compaction_payload;
use crate::runtime::{AccountTransport, AuthenticatedKey};
use crate::{AdapterError, GatewayRuntime, WireApi};
use axum::http::HeaderMap;
use serde_json::Value;

#[derive(Clone, Copy)]
pub(in crate::gateway) enum CodexCompactionIngress {
    Http { stream: bool },
    WebSocket,
    AccountCompact,
}

/// Keep the supplied messages and tool history. Only Codex with no permitted
/// non-SIWC route drops an opaque checkpoint it cannot carry.
pub(in crate::gateway) fn recover_siwc_codex_compaction(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    model: &str,
    headers: &HeaderMap,
    request: &mut Value,
    ingress: CodexCompactionIngress,
) -> Result<(), AdapterError> {
    if !is_managed_codex_client(headers) || has_reference(request, "conversation") {
        return Ok(());
    }
    let Some(items) = request.get("input").and_then(Value::as_array) else {
        return Ok(());
    };
    let mut foreign = items
        .iter()
        .filter_map(foreign_compaction_payload)
        .peekable();
    if foreign.peek().is_none() || foreign.any(|payload| payload.trim().is_empty()) {
        return Ok(());
    }
    let needs_replay = has_reference(request, "previous_response_id");
    if needs_replay {
        if !matches!(ingress, CodexCompactionIngress::WebSocket)
            || crate::protocol::previous_response_id(request).is_none()
        {
            return Ok(());
        }
    } else if !is_self_contained(request, items) {
        return Ok(());
    }
    let (protocols, stream) = match ingress {
        CodexCompactionIngress::Http { stream } => {
            (candidate_protocols(WireApi::Responses), stream)
        }
        CodexCompactionIngress::WebSocket => (candidate_protocols(WireApi::Responses), true),
        CodexCompactionIngress::AccountCompact => (&[WireApi::Responses][..], false),
    };
    let mut routes = runtime
        .configured_executor_routes(key, model, protocols, stream)
        .into_iter()
        .filter(|route| {
            !matches!(ingress, CodexCompactionIngress::AccountCompact) || route.account_id.is_some()
        });
    if !routes
        .next()
        .is_some_and(|route| route.account_transport == AccountTransport::Siwc)
        || routes.any(|route| route.account_transport != AccountTransport::Siwc)
    {
        return Ok(());
    }
    if needs_replay {
        // Let Codex resend its full window rather than discard a predecessor
        // or use a delta whose old setup and tool calls are absent.
        return Err(AdapterError::foreign_compaction_requires_full_replay());
    }
    request["input"]
        .as_array_mut()
        .expect("checked Codex history array")
        .retain(|item| foreign_compaction_payload(item).is_none());
    Ok(())
}

fn has_reference(request: &Value, field: &str) -> bool {
    request.get(field).is_some_and(|value| !value.is_null())
}

fn is_self_contained(request: &Value, items: &[Value]) -> bool {
    items.iter().any(|item| {
        item.get("type").is_none_or(|kind| kind == "message")
            && matches!(item["role"].as_str(), Some("user" | "assistant"))
            && item.get("content").is_some_and(|content| {
                content.as_str().is_some_and(|text| !text.trim().is_empty())
                    || content.as_array().is_some_and(|parts| !parts.is_empty())
            })
    }) && !items.iter().any(references_server_history)
        && !has_unpaired_responses_output(request)
}

fn references_server_history(item: &Value) -> bool {
    let Some(kind) = item["type"].as_str() else {
        return false;
    };
    matches!(kind, "item_reference" | "mcp_approval_response")
        || ((kind.ends_with("_call_output") || kind == "tool_search_output")
            && item["call_id"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty() || id.trim().len() > 256)
            && !super::codex_page_context::is_page_context(item))
}
