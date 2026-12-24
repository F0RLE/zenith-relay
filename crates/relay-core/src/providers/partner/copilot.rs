//! The tag is inside the protected execution frame. Absence means the
//! original individual-only grant, never a wildcard.
use super::*;
use serde_json::Value;

/// Eligibility is account-specific and precedes all per-wire observations.
pub(crate) fn visible_chat_model(row: &Value) -> bool {
    let Some(id) = row.get("id").and_then(Value::as_str) else {
        return false;
    };
    let allowed = |parent: &str, field: &str, expected: &str| {
        row.get(parent).is_none_or(|object| {
            object.is_object()
                && object
                    .get(field)
                    .is_none_or(|value| value == "" || value == expected)
        })
    };
    !id.trim().is_empty()
        && id.trim() == id
        && !matches!(
            id.strip_prefix("copilot/").unwrap_or(id),
            "auto" | "fusion-standard" | "fusion-high" | "fusion-max"
        )
        && allowed("policy", "state", "enabled")
        && allowed("capabilities", "type", "chat")
        && row.get("model_picker_enabled").is_none_or(|v| v == true)
}

#[test]
fn only_selectable_chat_models_are_visible() {
    use serde_json::json;
    assert!(visible_chat_model(&json!({"id":"legacy"})));
    assert!(visible_chat_model(
        &json!({"id":"a","model_picker_enabled":true,
        "policy":{"state":"enabled"},"capabilities":{"type":"chat"}})
    ));
    for row in [
        json!({"id":"a","policy":{"state":"disabled"}}),
        json!({"id":"a","policy":false}),
        json!({"id":"a","capabilities":{"type":"decisions"}}),
        json!({"id":"a","model_picker_enabled":false}),
        json!({"id":"a","model_picker_enabled":"true"}),
        json!({"id":"auto"}),
        json!({"id":"copilot/fusion-high"}),
        json!({"id":" "}),
    ] {
        assert!(!visible_chat_model(&row));
    }
}

const fn endpoint(root: &'static str) -> KeyEndpoint {
    KeyConnector::Partner(Provider::Copilot).endpoint(
        root,
        &[
            WireApi::ChatCompletions,
            WireApi::Responses,
            WireApi::Messages,
        ],
    )
}

pub(super) const ROUTES: &[(Option<&str>, KeyEndpoint)] = &[
    (None, endpoint("https://api.individual.githubcopilot.com")),
    (Some("general"), endpoint("https://api.githubcopilot.com")),
    (
        Some("business"),
        endpoint("https://api.business.githubcopilot.com"),
    ),
    (
        Some("enterprise"),
        endpoint("https://api.enterprise.githubcopilot.com"),
    ),
];

pub(super) fn route(tag: Option<&str>) -> Option<&'static KeyEndpoint> {
    ROUTES.iter().find(|(name, _)| *name == tag).map(|(_, r)| r)
}

pub(in crate::providers) fn tag(api: &str) -> Option<Option<&'static str>> {
    let root = api.strip_suffix('/').unwrap_or(api);
    ROUTES
        .iter()
        .find(|(_, r)| r.base_url == root)
        .map(|(name, _)| *name)
}
