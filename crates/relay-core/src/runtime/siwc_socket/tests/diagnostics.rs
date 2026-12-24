use super::*;
use crate::usage::{FullRequestReason, SocketReplayField, SocketReplayItemKind};

fn checkpoint(body: &Value, output: &Value, diagnostics: bool) -> planner::Checkpoint {
    planner::parse(&serde_json::to_vec(body).unwrap())
        .unwrap()
        .with_diagnostics(diagnostics, None)
        .plan(None)
        .state
        .complete(&json!({"id":"synthetic-response","status":"completed","output":output}))
        .unwrap()
}

#[test]
fn frame_sizes_use_final_utf8_values_and_leave_full_and_delta_bytes_unchanged() {
    let catalog = json!({"type":"additional_tools","role":"developer","tools":[
        {"type":"function","name":"PRIVATE_TOOL","description":"Тест \"\\\n🦀"}
    ]});
    let rules = json!({"role":"system","content":"PRIVATE_RULES"});
    let history = json!({"role":"user","content":"PRIVATE_HISTORY"});
    let suffix = json!({"role":"user","content":"Новая строка\nPRIVATE_SUFFIX"});
    let mut first = request(json!([catalog, rules, history]));
    first["tools"] = json!([{"type":"function","name":"PRIVATE_ROOT"}]);
    first["instructions"] = json!("PRIVATE_INSTRUCTIONS\n");
    let answer = json!({"type":"message","role":"assistant","content":"PRIVATE_ANSWER"});
    let parent = checkpoint(&first, &json!([answer]), true);
    let mut next = first.clone();
    next["input"]
        .as_array_mut()
        .unwrap()
        .extend([answer, suffix.clone()]);
    let json_len = |value: &Value| serde_json::to_vec(value).unwrap().len() as u64;
    for previous in [None, Some(&parent)] {
        let encoded = plan(&next, previous);
        let plain = planner::parse_observed(&serde_json::to_vec(&next).unwrap(), false)
            .unwrap()
            .with_diagnostics(false, None)
            .plan(previous);
        assert_eq!(plain.payload, encoded.payload);
        assert!(plain.frame_bytes.is_none());
        let frame: Value = serde_json::from_str(&encoded.payload).unwrap();
        let full = previous.is_none();
        assert_eq!(encoded.full_request_reason.is_some(), full);
        assert_eq!(
            encoded.repeated_tools_bytes(),
            (!full).then(|| json_len(&next["tools"]))
        );
        assert_eq!(plain.repeated_tools_bytes(), None);
        let sizes = encoded.frame_bytes.unwrap().parts;
        let declaration = if full { json_len(&catalog) } else { 0 };
        let system = if full { json_len(&rules) } else { 0 };
        assert_eq!(sizes.tools, json_len(&next["tools"]) + declaration);
        assert_eq!(sizes.instructions, json_len(&next["instructions"]) + system);
        assert_eq!(
            sizes.input,
            json_len(&frame["input"]) - declaration - system
        );
        if !full {
            assert_eq!(frame["input"], json!([suffix]));
        }
        assert_eq!(
            sizes.input + sizes.tools + sizes.instructions + sizes.other,
            encoded.payload.len() as u64
        );
        assert!(!serde_json::to_string(&sizes).unwrap().contains("PRIVATE"));
    }
    next["tools"][0]["name"] = json!("PRIVATE_CHANGED");
    let changed = plan(&next, Some(&parent));
    assert_eq!(
        changed.full_request_reason,
        Some(FullRequestReason::SocketSettingsChanged)
    );
    assert_eq!(changed.repeated_tools_bytes(), None);
}

#[test]
fn cache_baseline_uses_only_proven_deltas_and_valid_parent_usage() {
    let first = request(json!([{"role":"user","content":"PRIVATE_HISTORY"}]));
    let answer = json!({"type":"message","role":"assistant","content":"PRIVATE_ANSWER"});
    let mut next = request(json!([
        first["input"][0],answer,{"role":"user","content":"PRIVATE_SUFFIX"}
    ]));
    let complete = |debug, usage: Value| {
        planner::parse_observed(&serde_json::to_vec(&first).unwrap(), debug)
            .unwrap()
            .with_diagnostics(debug, None)
            .plan(None)
            .state
            .complete(&json!({"id":"PRIVATE_PARENT","status":"completed",
                "usage":usage,"output":[answer]}))
            .unwrap()
    };
    let valid = json!({"input_tokens":2048,"input_tokens_details":{"cached_tokens":0}});
    for parent in [
        complete(false, valid.clone()),
        complete(true, Value::Null),
        complete(true, json!({"input_tokens":2048})),
        complete(
            true,
            json!({"input_tokens":2,"input_tokens_details":{"cached_tokens":3}}),
        ),
    ] {
        let delta = plan(&next, Some(&parent));
        assert!(delta.full_request_reason.is_none());
        assert!(delta.cache_baseline.is_none());
    }
    let parent = complete(true, valid);
    for (id, expected) in [
        (None, None),
        (Some(Value::Null), None),
        (Some(json!("PRIVATE_OTHER")), Some(false)),
        (Some(json!("PRIVATE_PARENT")), Some(true)),
    ] {
        if let Some(id) = id {
            next["prompt_cache_options"] = json!({"comparison_response_id":id});
        }
        let delta = plan(&next, Some(&parent));
        let evidence = delta.cache_baseline.unwrap();
        assert_eq!(evidence.previous_input_tokens, 2048);
        assert_eq!(evidence.previous_cached_input_tokens, 0);
        assert!(evidence.previous_prefix_mismatch_count.is_none());
        assert_eq!(evidence.suffix_items, 1);
        assert_eq!(
            evidence.first_suffix_kind,
            SocketReplayItemKind::UserMessage
        );
        assert_eq!(evidence.comparison_matches_checkpoint, expected);
        assert!(evidence.catalog_wire_changes.is_none());
        let encoded = serde_json::to_string(&evidence).unwrap();
        assert!(!encoded.contains("PRIVATE"));
        let quiet = planner::parse_observed(&serde_json::to_vec(&next).unwrap(), false)
            .unwrap()
            .plan(Some(&parent));
        assert!(quiet.cache_baseline.is_none());
        assert_eq!(quiet.payload, delta.payload);
    }
    next["input"][0]["content"] = json!("PRIVATE_EDIT");
    let full = plan(&next, Some(&parent));
    assert_eq!(
        full.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    assert!(full.cache_baseline.is_none());
}

#[test]
fn cache_parent_prefix_counts_require_a_complete_classified_report() {
    let body = request(json!([]));
    let output = json!({"type":"message","role":"assistant","content":"done"});
    let next = request(json!([output, {"role":"user","content":"next"}]));
    let mismatch = json!({"type":"reasoning","action":"removed",
        "reason":"prefix_mismatch","id":"PRIVATE_REASONING"});
    for (transformations, expected) in [
        (Value::Null, None),
        (json!([]), Some(0)),
        (json!([mismatch]), Some(1)),
        (json!([mismatch, {}]), None),
        (Value::Array(vec![mismatch; 1025]), None),
    ] {
        let parent = plan(&body, None)
            .state
            .complete(
                &json!({"id":"parent","status":"completed","output":[output],
                "input_transformations":transformations,
                "usage":{"input_tokens":600,"input_tokens_details":{"cached_tokens":100}}}),
            )
            .unwrap();
        let evidence = plan(&next, Some(&parent)).cache_baseline.unwrap();
        assert_eq!(evidence.previous_prefix_mismatch_count, expected);
        assert!(
            !serde_json::to_string(&evidence)
                .unwrap()
                .contains("PRIVATE")
        );
    }
}

#[test]
fn output_mismatch_reports_only_fixed_field_labels_and_relative_index() {
    let body = request(json!([{"role":"user","content":"synthetic private input"}]));
    let reasoning = json!({"type":"reasoning","id":"synthetic-reasoning-id",
        "summary":[],"encrypted_content":"synthetic-private-cipher"});
    let message = json!({"type":"message","id":"synthetic-message-id","role":"assistant",
        "content":[{"type":"output_text","text":"synthetic private reply"}],
        "synthetic-private-extension-key":"synthetic private extension value"});
    let checkpoint = checkpoint(&body, &json!([reasoning, message]), true);
    let mut edited = message;
    edited["id"] = json!("synthetic-edited-id");
    edited["content"][0]["text"] = json!("synthetic edited text");
    edited
        .as_object_mut()
        .unwrap()
        .remove("synthetic-private-extension-key");
    let mut next = body;
    next["input"].as_array_mut().unwrap().extend([
        reasoning,
        edited,
        json!({"role":"user","content":"synthetic next"}),
    ]);
    let planned = plan(&next, Some(&checkpoint));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketOutputChanged)
    );
    let mismatch = planned.output_mismatch.unwrap();
    assert_eq!(mismatch.output_index, 1);
    assert_eq!(
        mismatch.fields,
        vec![
            SocketReplayField::Id,
            SocketReplayField::Content,
            SocketReplayField::Other
        ]
    );
    assert_eq!(
        serde_json::to_value(&mismatch).unwrap(),
        json!({
            "outputIndex":1,"fields":["id","content","other"],
            "itemKind":"message", "unknownFields":{
                "added":0,"removed":1,"changed":0,"nullOnly":false,"truncated":false,
                "singleRemovedType":"string"
            }
        })
    );
    let encoded = serde_json::to_string(&mismatch).unwrap();
    assert!(!encoded.contains("synthetic"));
    let full: Value = serde_json::from_str(&planned.payload).unwrap();
    assert_eq!(full["input"], next["input"]);
    assert!(full.get("previous_response_id").is_none());
}

#[test]
fn malformed_output_provenance_has_a_fixed_label_without_disclosing_its_value() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let output = json!({"type":"reasoning","id":"rs_test","summary":[],
        "created_by":{"synthetic-private-key":"synthetic-private-value"}});
    let checkpoint = checkpoint(&body, &json!([output]), true);
    let mut replay = output;
    replay.as_object_mut().unwrap().remove("created_by");
    let mut next = body;
    next["input"]
        .as_array_mut()
        .unwrap()
        .extend([replay, json!({"role":"user","content":"synthetic next"})]);
    let planned = plan(&next, Some(&checkpoint));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketOutputChanged)
    );
    let mismatch = planned.output_mismatch.unwrap();
    assert_eq!(mismatch.fields, vec![SocketReplayField::CreatedBy]);
    assert!(mismatch.unknown_fields.is_none());
    let encoded = serde_json::to_string(&mismatch).unwrap();
    assert!(encoded.contains("created_by"));
    assert!(!encoded.contains("synthetic"));
}

#[test]
fn documented_semantic_fields_are_identified_without_relaxing_continuation() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    for (kind, field, value, expected) in [
        (
            "tool_search_call",
            "execution",
            json!("client"),
            SocketReplayField::Execution,
        ),
        (
            "tool_search_output",
            "tools",
            json!([]),
            SocketReplayField::Tools,
        ),
        (
            "web_search_call",
            "action",
            json!({"type":"search","query":"synthetic private query"}),
            SocketReplayField::Action,
        ),
        (
            "agent_message",
            "author",
            json!("synthetic private author"),
            SocketReplayField::Author,
        ),
        (
            "agent_message",
            "recipient",
            json!("synthetic private recipient"),
            SocketReplayField::Recipient,
        ),
        (
            "image_generation_call",
            "result",
            json!("synthetic private image"),
            SocketReplayField::Result,
        ),
        (
            "image_generation_call",
            "revised_prompt",
            json!("synthetic private prompt"),
            SocketReplayField::RevisedPrompt,
        ),
    ] {
        let item = json!({"type":kind,"id":"synthetic"});
        let checkpoint = checkpoint(&body, &json!([item]), true);
        let mut edited = item;
        edited[field] = value;
        let mut next = body.clone();
        next["input"]
            .as_array_mut()
            .unwrap()
            .extend([edited, json!({"role":"user","content":"synthetic next"})]);
        let planned = plan(&next, Some(&checkpoint));
        assert_eq!(
            planned.full_request_reason,
            Some(FullRequestReason::SocketOutputChanged)
        );
        let mismatch = planned.output_mismatch.unwrap();
        assert_eq!(mismatch.fields, vec![expected]);
        assert_eq!(mismatch.unknown_fields, None);
        assert!(
            !serde_json::to_string(&mismatch)
                .unwrap()
                .contains("synthetic")
        );
    }
}

#[test]
fn unknown_extension_changes_are_bounded_content_free_and_never_authorize_replay() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let item = json!({"type":"reasoning","id":"synthetic","summary":[],
        "synthetic-removed":null,"synthetic-changed":"synthetic private before"});
    let checkpoint = checkpoint(&body, &json!([item]), true);
    for null_only in [false, true] {
        let mut edited = item.clone();
        edited.as_object_mut().unwrap().remove("synthetic-removed");
        edited["synthetic-added"] = Value::Null;
        if !null_only {
            edited["synthetic-changed"] = json!("synthetic private after");
        }
        let mut next = body.clone();
        next["input"]
            .as_array_mut()
            .unwrap()
            .extend([edited, json!({"role":"user","content":"synthetic next"})]);
        let planned = plan(&next, Some(&checkpoint));
        assert_eq!(
            planned.full_request_reason,
            Some(FullRequestReason::SocketOutputChanged)
        );
        let mismatch = planned.output_mismatch.unwrap();
        assert_eq!(mismatch.item_kind, Some(SocketReplayItemKind::Reasoning));
        assert_eq!(mismatch.fields, vec![SocketReplayField::Other]);
        let unknown = mismatch.unknown_fields.unwrap();
        assert_eq!(unknown.added, 1);
        assert_eq!(unknown.removed, 1);
        assert_eq!(unknown.changed, u32::from(!null_only));
        assert_eq!(unknown.null_only, null_only);
        assert!(!unknown.truncated);
        assert!(unknown.single_removed_type.is_none());
        assert!(
            !serde_json::to_string(&mismatch)
                .unwrap()
                .contains("synthetic")
        );
        let full: Value = serde_json::from_str(&planned.payload).unwrap();
        assert_eq!(full["input"], next["input"]);
    }
}

#[test]
fn truncated_unknown_proofs_cannot_claim_null_only_or_change_replay_decisions() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let mut item = json!({"type":"reasoning","id":"synthetic","summary":[]});
    for index in 0..17 {
        item[format!("synthetic-private-field-{index}")] = Value::Null;
    }
    let checkpoint = checkpoint(&body, &json!([item]), true);
    let mut next = body;
    next["input"].as_array_mut().unwrap().extend([
        json!({"type":"reasoning","id":"synthetic","summary":[]}),
        json!({"role":"user","content":"synthetic next"}),
    ]);
    let planned = plan(&next, Some(&checkpoint));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketOutputChanged)
    );
    let mismatch = planned.output_mismatch.unwrap();
    let unknown = mismatch.unknown_fields.unwrap();
    assert_eq!(unknown.removed, 16);
    assert!(unknown.truncated);
    assert!(unknown.single_removed_type.is_none());
    assert!(!unknown.null_only);
    assert!(
        !serde_json::to_string(&mismatch)
            .unwrap()
            .contains("synthetic")
    );
}

#[test]
fn bounded_unknown_proofs_do_not_invent_changes_when_json_key_order_differs() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let mut item = json!({"type":"reasoning","id":"synthetic","summary":[]});
    for index in 0..20 {
        item[format!("synthetic-private-field-{index}")] = Value::Null;
    }
    let checkpoint = checkpoint(&body, &json!([item]), true);
    let mut edited = serde_json::Map::new();
    for (name, value) in item.as_object().unwrap().iter().rev() {
        edited.insert(name.clone(), value.clone());
    }
    edited.insert("status".into(), json!("incomplete"));
    edited.insert("synthetic-private-field-20".into(), json!(true));
    let mut next = body;
    next["input"].as_array_mut().unwrap().extend([
        Value::Object(edited),
        json!({"role":"user","content":"synthetic next"}),
    ]);
    let planned = plan(&next, Some(&checkpoint));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketOutputChanged)
    );
    let mismatch = planned.output_mismatch.unwrap();
    let unknown = mismatch.unknown_fields.unwrap();
    assert_eq!(unknown.changed, 0);
    assert!(unknown.added <= 1);
    assert_eq!(unknown.removed, 0);
    assert!(unknown.truncated);
    assert!(!unknown.null_only);
    let full: Value = serde_json::from_str(&planned.payload).unwrap();
    assert_eq!(full["input"], next["input"]);
}

#[test]
fn field_proofs_are_optional_bounded_and_never_authorize_changed_history() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let output: Vec<_> = (0..33)
        .map(|index| {
            json!({"type":"message","id":format!("msg_{index}"),
        "role":"assistant","content":[{"type":"output_text","text":"synthetic"}]})
        })
        .collect();
    let mut next = body.clone();
    next["input"].as_array_mut().unwrap().extend(output.clone());
    next["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"next"}));
    for diagnostics in [false, true] {
        let checkpoint = checkpoint(&body, &json!(output), diagnostics);
        for index in [31, 32] {
            let mut changed = next.clone();
            changed["input"][index + 1]["content"][0]["text"] = json!("synthetic edited");
            let planned = plan(&changed, Some(&checkpoint));
            assert_eq!(
                planned.full_request_reason,
                Some(FullRequestReason::SocketOutputChanged)
            );
            assert_eq!(planned.output_mismatch.is_some(), diagnostics && index < 32);
            if let Some(mismatch) = planned.output_mismatch {
                assert_eq!(mismatch.output_index, index as u32);
                assert_eq!(mismatch.fields, vec![SocketReplayField::Content]);
            }
        }
        let disabled = planner::parse(&serde_json::to_vec(&next).unwrap())
            .unwrap()
            .plan(Some(&checkpoint));
        assert!(disabled.output_mismatch.is_none());
    }
}

#[test]
fn execution_and_encryption_fields_use_fixed_labels_without_exposing_values() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    for (field, value, expected) in [
        ("async", json!(true), SocketReplayField::Async),
        (
            "encrypted_function_args",
            json!(["synthetic-private-cipher"]),
            SocketReplayField::EncryptedFunctionArgs,
        ),
    ] {
        let call = json!({"type":"function_call","id":"fc_test","call_id":"call_test",
            "name":"lookup","arguments":"{}"});
        let checkpoint = checkpoint(&body, &json!([call]), true);
        let mut replay = call;
        replay[field] = value;
        let mut next = body.clone();
        next["input"].as_array_mut().unwrap().extend([
            replay,
            json!({"type":"function_call_output","call_id":"call_test","output":"synthetic"}),
        ]);
        let planned = plan(&next, Some(&checkpoint));
        assert_eq!(
            planned.full_request_reason,
            Some(FullRequestReason::SocketOutputChanged)
        );
        let mismatch = planned.output_mismatch.unwrap();
        assert_eq!(mismatch.fields, vec![expected]);
        assert!(
            !serde_json::to_string(&mismatch)
                .unwrap()
                .contains("synthetic")
        );
    }
}

#[test]
fn missing_fields_are_classified_without_exposing_values_or_weakening_other_reasons() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let call = json!({"type":"function_call","id":"fc_test","call_id":"call_test",
        "name":"lookup","arguments":"{\"synthetic-private-key\":1}"});
    let checkpoint = checkpoint(&body, &json!([call]), true);
    let mut replay = call;
    replay.as_object_mut().unwrap().remove("arguments");
    let mut next = body;
    next["input"].as_array_mut().unwrap().extend([
        replay,
        json!({"type":"function_call_output","call_id":"call_test","output":"synthetic"}),
    ]);
    assert_eq!(
        plan(&next, Some(&checkpoint))
            .output_mismatch
            .unwrap()
            .fields,
        vec![SocketReplayField::Arguments]
    );
    next["input"][0]["content"] = json!("synthetic changed prefix");
    let history = plan(&next, Some(&checkpoint));
    assert_eq!(
        history.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    assert!(history.output_mismatch.is_none());
    next["model"] = json!("synthetic-other-model");
    let settings = plan(&next, Some(&checkpoint));
    assert_eq!(
        settings.full_request_reason,
        Some(FullRequestReason::SocketSettingsChanged)
    );
    assert!(settings.output_mismatch.is_none());
}
