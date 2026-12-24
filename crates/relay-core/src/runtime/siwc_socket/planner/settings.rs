//! Replay uses complete proofs, never diagnostic attribution.
use super::{Fingerprint, RequestState, fingerprint};
use crate::json_fingerprint::canonical_fields_sha256;
use crate::usage::SocketSettingsChange::{self, *};
use serde_json::{Map, Value};

const FIELDS: [(&str, SocketSettingsChange); 9] = [
    ("tools", Tools),
    ("tool_choice", ToolChoice),
    ("parallel_tool_calls", ParallelToolCalls),
    ("instructions", Instructions),
    ("reasoning", Reasoning),
    ("text", Text),
    ("service_tier", ServiceTier),
    ("prompt_cache_key", PromptCacheKey),
    ("prompt_cache_options", PromptCacheOptions),
];

pub(super) struct Proof {
    fields: [Option<Fingerprint>; FIELDS.len()],
    other: Fingerprint,
}

impl Proof {
    /// Compare either prepared request to the actual tool-disabled frame.
    pub(super) fn catalog_wire_changes(
        &self,
        frame: &Map<String, Value>,
    ) -> crate::usage::SocketCatalogWireChanges {
        let changed = |field| {
            let i = FIELDS.iter().position(|(_, key)| *key == field).unwrap();
            self.fields[i] != frame.get(FIELDS[i].0).map(fingerprint)
        };
        crate::usage::SocketCatalogWireChanges {
            tools: changed(Tools),
            tool_choice: changed(ToolChoice),
            parallel_tool_calls: changed(ParallelToolCalls),
        }
    }
}

/// Borrow the catalog, instructions and unknown extensions. Only the two
/// option objects need a comparison-only projection; never edit the wire.
pub(super) fn fingerprints(
    object: &Map<String, Value>,
    diagnostics: bool,
) -> (Fingerprint, Fingerprint, Option<Box<Proof>>) {
    let options = |key: &str| object.get(key).and_then(Value::as_object).cloned();
    let stream = options("stream_options").map(|mut fields| {
        if fields
            .get("include_obfuscation")
            .is_some_and(Value::is_boolean)
        {
            fields.remove("include_obfuscation");
        }
        Value::Object(fields)
    });
    let prompt = options("prompt_cache_options").map(|mut fields| {
        fields.remove("comparison_response_id");
        if fields.get("prewarm") == Some(&Value::Bool(false)) {
            fields.remove("prewarm");
        }
        Value::Object(fields)
    });
    let normalized = || {
        object.iter().filter_map(|(name, value)| {
            let projected = match name.as_str() {
                "client_metadata"
                    if value.is_null()
                        || value
                            .as_object()
                            .is_some_and(|fields| fields.values().all(Value::is_string)) =>
                {
                    return None;
                }
                "stream_options" => stream.as_ref(),
                "prompt_cache_options" => prompt.as_ref(),
                _ => None,
            };
            match projected {
                Some(Value::Object(fields)) if fields.is_empty() => None,
                _ => Some((name, projected.unwrap_or(value))),
            }
        })
    };
    let complete = canonical_fields_sha256(normalized()).expect("JSON serializes");
    // Only for the one-way transition to an explicitly tool-disabled socket
    // turn. All other controls, including unknown extensions, remain binding.
    let tool_fields = ["tools", "tool_choice", "parallel_tool_calls"];
    let without_tools = if tool_fields.iter().any(|name| object.contains_key(*name)) {
        canonical_fields_sha256(
            normalized().filter(|(name, _)| !tool_fields.contains(&name.as_str())),
        )
        .expect("JSON serializes")
    } else {
        complete
    };
    let observation = diagnostics.then(|| {
        let mut fields = [None; FIELDS.len()];
        let mut other = Vec::new();
        for (name, value) in normalized() {
            if let Some(i) = FIELDS.iter().position(|(key, _)| *key == name.as_str()) {
                fields[i] = Some(fingerprint(value));
            } else {
                other.push((name, value));
            }
        }
        let other = canonical_fields_sha256(other.into_iter()).expect("JSON serializes");
        Box::new(Proof { fields, other })
    });
    (complete, without_tools, observation)
}

pub(super) fn changes(previous: &RequestState, next: &RequestState) -> Vec<SocketSettingsChange> {
    let mut changes = Vec::new();
    match (previous.catalog_contract, next.catalog_contract) {
        (None, Some(_)) => changes.push(CatalogAdded),
        (Some(_), None) => changes.push(CatalogRemoved),
        (Some(a), Some(b)) if a != b => changes.push(CatalogChanged),
        _ => {}
    }
    if previous.settings != next.settings {
        let (Some(a), Some(b)) = (&previous.observed_settings, &next.observed_settings) else {
            changes.push(Unclassified);
            return changes;
        };
        for (i, (_, label)) in FIELDS.into_iter().enumerate() {
            if a.fields[i] != b.fields[i] {
                changes.push(label);
            }
        }
        if a.other != b.other {
            changes.push(Other);
        }
    }
    changes
}

#[test]
fn borrowed_settings_match_the_complete_normalized_object_without_changing_the_wire() {
    use serde_json::json;
    let normalized = json!({
        "tools": [{"name":"synthetic","description":"test".repeat(65_536)}],
        "stream_options": {"extension":1},
        "prompt_cache_options": {"extension":2},
        "unknown": [{"nested":true}]
    });
    let expected = fingerprint(&normalized);
    let mut wire = normalized;
    wire["client_metadata"] = json!({"turn":"synthetic"});
    wire["stream_options"]["include_obfuscation"] = json!(true);
    wire["prompt_cache_options"]["comparison_response_id"] = json!("synthetic");
    wire["prompt_cache_options"]["prewarm"] = json!(false);
    let bytes = serde_json::to_vec(&wire).unwrap();
    for enabled in [false, true] {
        let (actual, _, observed) = fingerprints(wire.as_object().unwrap(), enabled);
        assert_eq!(actual, expected);
        assert_eq!(observed.is_some(), enabled);
    }
    assert_eq!(serde_json::to_vec(&wire).unwrap(), bytes);
    wire["tools"][0]["description"] = json!("changed");
    assert_ne!(fingerprints(wire.as_object().unwrap(), false).0, expected);
}
