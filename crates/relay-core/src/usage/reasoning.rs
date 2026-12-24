use super::UsageEvent;
use crate::WireApi;
use crate::protocol::request_controls::{bridge_effort_for_budget, explicit_reasoning_effort};
use serde_json::Value;
/// Whitelisted reasoning effort metadata for one Usage event.
///
/// Read-only record of the requested and prepared-wire values. Capability
/// resolution and routing belong to their respective owners.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ReasoningEffortDiagnostics {
    pub(crate) requested: Option<String>,
    pub(crate) effective: Option<String>,
}

impl ReasoningEffortDiagnostics {
    pub(crate) fn from_bodies(
        client_body: &Value,
        upstream_body: &Value,
        client_wire_api: WireApi,
        upstream_wire_api: WireApi,
    ) -> Self {
        Self {
            requested: observed_reasoning_effort(client_body, client_wire_api),
            effective: observed_reasoning_effort(upstream_body, upstream_wire_api),
        }
    }

    /// BPS has a Responses endpoint but uses a flat effort field in its payload.
    pub(crate) fn from_basis_points_bodies(
        client_body: &Value,
        upstream_body: &Value,
        client_wire_api: WireApi,
    ) -> Self {
        Self {
            requested: observed_reasoning_effort(client_body, client_wire_api),
            effective: upstream_body
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .and_then(normalize_reasoning_effort),
        }
    }

    pub(crate) fn apply_to(&self, event: &mut UsageEvent) {
        event.requested_reasoning_effort.clone_from(&self.requested);
        event.effective_reasoning_effort.clone_from(&self.effective);
    }
}

fn observed_reasoning_effort(request: &Value, wire_api: WireApi) -> Option<String> {
    explicit_reasoning_effort(request, wire_api)
        .and_then(normalize_reasoning_effort)
        .or_else(|| implicit_reasoning_effort(request, wire_api))
}

pub(crate) fn implicit_reasoning_effort(request: &Value, wire_api: WireApi) -> Option<String> {
    let budget = match wire_api {
        WireApi::Messages => match request.pointer("/thinking/type")?.as_str()? {
            "disabled" => return Some("none".into()),
            "enabled" => request.pointer("/thinking/budget_tokens"),
            _ => None,
        },
        WireApi::Gemini => request.pointer("/generationConfig/thinkingConfig/thinkingBudget"),
        _ => None,
    }?
    .as_u64()?;
    if budget == 0 && wire_api == WireApi::Messages {
        return None;
    }
    bridge_effort_for_budget(budget).map(str::to_owned)
}

/// Returns a canonical diagnostic effort value, rejecting arbitrary text.
pub fn normalize_reasoning_effort(effort_text: &str) -> Option<String> {
    let canonical_effort = crate::catalog::canonical_reasoning_level(effort_text);
    matches!(
        canonical_effort.as_str(),
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
    )
    .then_some(canonical_effort)
}
