use super::*;
use crate::usage::{FullRequestReason, SocketHistoryRejection, SocketInputBoundary};

fn continued_request(body: &Value) -> (planner::Checkpoint, Value, Value) {
    let output = json!({"type":"message","id":"msg_test","role":"assistant",
        "content":[{"type":"output_text","text":"synthetic answer"}]});
    let checkpoint = plan(body, None)
        .state
        .complete(&json!({"id":"first","status":"completed","output":[output]}))
        .unwrap();
    let new_input = json!({"role":"user","content":"synthetic next"});
    let mut next = body.clone();
    next["input"]
        .as_array_mut()
        .unwrap()
        .extend([output, new_input.clone()]);
    (checkpoint, next, new_input)
}

#[test]
fn client_tracing_changes_preserve_delta_and_current_wire_metadata() {
    let plain = request(json!([{"role":"user","content":"synthetic"}]));
    for previous in [
        None,
        Some(Value::Null),
        Some(json!({})),
        Some(json!({"turn":"synthetic-before"})),
    ] {
        let mut body = plain.clone();
        if let Some(metadata) = previous {
            body["client_metadata"] = metadata;
        }
        let (checkpoint, next, new_input) = continued_request(&body);
        for current in [
            None,
            Some(Value::Null),
            Some(json!({})),
            Some(json!({"turn":"synthetic-after"})),
        ] {
            let mut next = next.clone();
            next.as_object_mut().unwrap().remove("client_metadata");
            if let Some(metadata) = current {
                next["client_metadata"] = metadata;
            }
            let planned = plan(&next, Some(&checkpoint));
            assert_eq!(planned.full_request_reason, None);
            let encoded: Value = serde_json::from_str(&planned.payload).unwrap();
            assert_eq!(encoded["previous_response_id"], "first");
            assert_eq!(encoded["input"], json!([new_input]));
            assert_eq!(encoded.get("client_metadata"), next.get("client_metadata"));
        }
    }
}

#[test]
fn catalog_removal_never_restores_permissions_or_discloses_unknown_settings() {
    use crate::usage::SocketSettingsChange::*;
    let catalog = Catalog(CatalogReplay::new(&json!([{"name":"synthetic"}])));
    let mut body = request(json!([
        {"type":"additional_tools","role":"developer","tools":[{"name":"synthetic"}]},
        {"role":"developer","content":"synthetic index"},
        {"role":"user","content":"synthetic input"}
    ]));
    body["parallel_tool_calls"] = json!(true);
    let output = json!({"type":"message","role":"assistant","content":[]});
    let checkpoint = planner::parse(&serde_json::to_vec(&body).unwrap())
        .unwrap()
        .with_diagnostics(true, None)
        .plan_catalog(None, Some(&catalog), None)
        .state
        .complete(&json!({"id":"prior","status":"completed","output":[output]}))
        .unwrap();
    let mut next = request(json!([body["input"][2],output,{"role":"user","content":"next"}]));
    next["parallel_tool_calls"] = json!(false);
    next["synthetic_private"] = json!("private_value");
    let planned = plan(&next, Some(&checkpoint));
    assert_eq!(
        planned.full_request_reason,
        Some(FullRequestReason::SocketSettingsChanged)
    );
    assert_eq!(
        planned.settings_changes,
        [CatalogRemoved, ParallelToolCalls, Other]
    );
    let comparison = planned.input_comparison.unwrap();
    assert_eq!(comparison.shared_items, 0);
    assert_eq!(comparison.previous_catalog_header_items, 2);
    assert_eq!(comparison.current_catalog_header_items, 0);
    assert_eq!(comparison.shared_after_catalog_headers, 1);
    assert_eq!(comparison.boundary, Some(SocketInputBoundary::PriorPrefix));
    assert!(comparison.history_rejection.is_none());
    assert!(comparison.public_input.unwrap().first_difference.is_none());
    let mut edited = next.clone();
    edited["input"][0]["content"] = json!("different");
    assert_eq!(
        plan(&edited, Some(&checkpoint))
            .input_comparison
            .unwrap()
            .shared_after_catalog_headers,
        0
    );
    let wire: Value = serde_json::from_str(&planned.payload).unwrap();
    assert_eq!(wire["input"], next["input"]);
    assert!(wire.get("tools").is_none() && wire.get("previous_response_id").is_none());
    let disabled = planner::parse_observed(&serde_json::to_vec(&next).unwrap(), false)
        .unwrap()
        .plan(Some(&checkpoint));
    assert_eq!(disabled.payload, planned.payload);
    assert!(disabled.settings_changes.is_empty());
    assert!(disabled.input_comparison.is_none());
}

#[test]
fn disabled_catalog_wire_deltas_isolate_choice_from_parallel_without_enabling_tools() {
    let catalog = Catalog(CatalogReplay::new(&json!([])));
    let mut prior = request(json!([
        {"type":"additional_tools","role":"developer","tools":[]},
        {"role":"developer","content":"index"},
        {"role":"user","content":"task"}
    ]));
    prior["tools"] = json!([]);
    let output = json!({"type":"message","role":"assistant","content":"ok"});
    let mut next = request(json!([prior["input"][2],output,{"role":"user","content":"next"}]));
    next["tools"] = json!([]);
    next["parallel_tool_calls"] = json!(false);
    for (choice, parallel) in [
        ("auto", true),
        ("auto", false),
        ("none", true),
        ("none", false),
    ] {
        prior["tool_choice"] = json!(choice);
        prior["parallel_tool_calls"] = json!(parallel);
        let mut checkpoint = planner::parse(&serde_json::to_vec(&prior).unwrap())
            .unwrap()
            .with_diagnostics(true, None)
            .plan_catalog(None, Some(&catalog), None)
            .state
            .complete(
                &json!({"id":"parent","status":"completed","output":[output],
                "input_transformations":[],
                "usage":{"input_tokens":500,"input_tokens_details":{"cached_tokens":100}}}),
            )
            .unwrap();
        let approval = CatalogCheckpointApproval::default();
        checkpoint.catalog_approval = Some(approval.clone());
        approval.approve();
        let delta = plan(&next, Some(&checkpoint));
        let parent = delta.cache_baseline.unwrap();
        let wire = parent.catalog_wire_changes.unwrap();
        assert_eq!(parent.previous_prefix_mismatch_count, Some(0));
        assert!(!wire.tools);
        assert_eq!(wire.tool_choice, choice != "none");
        assert_eq!(wire.parallel_tool_calls, parallel);
        let frame: Value = serde_json::from_str(&delta.payload).unwrap();
        assert_eq!(frame["previous_response_id"], "parent");
        assert_eq!(frame["tools"], json!([]));
        assert_eq!(frame["tool_choice"], "none");
        assert_eq!(frame["parallel_tool_calls"], false);
    }
}

#[test]
fn inert_search_requires_a_verified_return_and_a_content_free_root() {
    let catalog = Catalog(CatalogReplay::new(&json!([{"name":"info"}])));
    let mut initial = request(json!([
        {"type":"additional_tools","role":"developer","tools":[]},
        {"role":"developer","content":"index"},
        {"role":"user","content":"task"}
    ]));
    let call = json!({"type":"function_call","call_id":"a","name":"info","arguments":"{}"});
    let result = json!({"type":"function_call_output","call_id":"a","output":"answer"});
    let mut next = request(json!([initial["input"][2], call, result]));
    next["tools"] = json!([]);
    next["parallel_tool_calls"] = json!(false);
    initial["parallel_tool_calls"] = json!(true);
    for (root, keep) in [
        (json!([{"type":"web_search"}]), true),
        (
            json!([{"type":"web_search","external_web_access":true,"search_context_size":"low"}]),
            true,
        ),
        (
            json!([{"type":"web_search","user_location":{"city":"PRIVATE"}}]),
            false,
        ),
        (
            json!([{"type":"web_search","filters":{"allowed_domains":["PRIVATE"]}}]),
            false,
        ),
        (
            json!([{"type":"web_search","external_web_access":"PRIVATE"}]),
            false,
        ),
        (json!([{"type":"web_search"},{"type":"clock"}]), false),
        (json!([{"type":"clock"}]), false),
    ] {
        initial["tools"] = root.clone();
        let mut checkpoint = planner::parse(&serde_json::to_vec(&initial).unwrap())
            .unwrap()
            .with_diagnostics(true, None)
            .plan_catalog(None, Some(&catalog), None)
            .state
            .complete(&json!({"id":"resp","status":"completed","output":[call],
                "usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":80}}}))
            .unwrap();
        let approval = CatalogCheckpointApproval::default();
        checkpoint.catalog_approval = Some(approval.clone());
        assert!(plan(&next, Some(&checkpoint)).full_request_reason.is_some());
        approval.approve();
        let quiet = planner::parse_observed(&serde_json::to_vec(&next).unwrap(), false)
            .unwrap()
            .plan(Some(&checkpoint));
        let delta = plan(&next, Some(&checkpoint));
        assert_eq!(delta.payload, quiet.payload);
        assert!(quiet.cache_baseline.is_none());
        let parent = delta.cache_baseline.as_ref().unwrap();
        assert!(parent.second_suffix_kind.is_none());
        let mut two = next.clone();
        two["input"].as_array_mut().unwrap().push(json!({
            "role":"user","content":"PRIVATE second suffix item"
        }));
        let extended = plan(&two, Some(&checkpoint));
        let observed = extended.cache_baseline.unwrap();
        assert_eq!(
            observed.second_suffix_kind,
            Some(crate::usage::SocketReplayItemKind::UserMessage)
        );
        assert!(
            !serde_json::to_string(&observed)
                .unwrap()
                .contains("PRIVATE")
        );
        let changes = parent.catalog_wire_changes.unwrap();
        assert_eq!(changes.tools, !keep);
        assert!(changes.tool_choice && changes.parallel_tool_calls);
        assert!(!serde_json::to_string(parent).unwrap().contains("PRIVATE"));
        assert!(!delta.payload.contains("PRIVATE"));
        let frame: Value = serde_json::from_str(&delta.payload).unwrap();
        assert_eq!(frame["tools"], if keep { root } else { json!([]) });
        assert_eq!(frame["input"], json!([result]));
        assert_eq!(frame["tool_choice"], "none");
        assert_eq!(frame["parallel_tool_calls"], false);
        assert_eq!(delta.state.web_search_declared, Some(keep));
        let mut foreign = next.clone();
        foreign["input"][2]["call_id"] = json!("other");
        let frame: Value =
            serde_json::from_str(&plan(&foreign, Some(&checkpoint)).payload).unwrap();
        assert_eq!(frame["tools"], json!([]));
        let mut edited = next.clone();
        edited["input"][0]["content"] = json!("different");
        let frame: Value = serde_json::from_str(&plan(&edited, Some(&checkpoint)).payload).unwrap();
        assert!(frame.get("previous_response_id").is_none());
        assert_eq!(frame["tools"], json!([]));
    }
}

#[test]
fn codex_text_compaction_requires_current_metadata_and_an_exact_ordinary_replay() {
    let prepare = |mut body: Value| {
        let prepared = crate::providers::chatgpt::prepare_siwc_request(&mut body).unwrap();
        planner::parse_observed(&serde_json::to_vec(&body).unwrap(), false)
            .unwrap()
            .with_tool_turn(prepared.tool_turn)
    };
    let user = json!({"type":"message","role":"user","content":"Initial task"});
    let call = json!({"type":"function_call","name":"lookup","call_id":"a","arguments":"{}"});
    let result = json!({"type":"function_call_output","call_id":"a","output":"Value"});
    let instruction = json!({"type":"message","role":"user","content":"Summary"});
    let tool = json!({"type":"function","name":"lookup","parameters":{"type":"object"}});
    let declaration = json!({"type":"additional_tools","role":"developer","tools":[tool]});
    let checkpoint = |body| {
        prepare(body)
            .plan(None)
            .state
            .complete(&json!({"id":"prior","status":"completed","output":[call]}))
            .unwrap()
    };
    let mut first = request(json!([user]));
    first["tools"] = json!([tool]);
    first["parallel_tool_calls"] = json!(true);
    let prior = checkpoint(first.clone());
    let mut next = request(json!([user, call, result, instruction]));
    next["tools"] = json!([]);
    next["parallel_tool_calls"] = json!(false);
    next["tool_choice"] = json!("auto");
    let metadata = |kind: &str, implementation: &str| {
        json!({"x-codex-turn-metadata":json!({
            "request_kind":kind,"compaction":{"implementation":implementation}
        }).to_string()})
    };
    next["client_metadata"] = metadata("compaction", "responses");
    let planned = prepare(next.clone()).plan(Some(&prior));
    assert!(planned.full_request_reason.is_none());
    assert!(planned.state.catalog_disabled);
    let full = |body: Value, parent: &planner::Checkpoint| {
        let fallback = prepare(body.clone()).plan(Some(parent));
        assert!(fallback.full_request_reason.is_some(), "{body}");
        assert!(!fallback.state.catalog_disabled);
        let wire: Value = serde_json::from_str(&fallback.payload).unwrap();
        assert!(wire.get("previous_response_id").is_none());
        assert_eq!(wire["input"], body["input"]);
        assert_eq!(wire["tool_choice"], body["tool_choice"]);
    };
    for (path, value) in [
        ("/client_metadata", json!({})),
        ("/client_metadata", metadata("turn", "responses")),
        (
            "/client_metadata",
            metadata("compaction", "responses_compaction_v2"),
        ),
        ("/client_metadata", json!({"x-codex-turn-metadata":"{"})),
        ("/input/0/content", json!("Edited task")),
        ("/input/1/arguments", json!("{\"changed\":true}")),
        ("/input/2", declaration.clone()),
        (
            "/input/2",
            json!({"type":"configuration_update","tool_choice":"required"}),
        ),
        ("/input/3/role", json!("developer")),
        ("/reasoning/effort", json!("medium")),
        ("/parallel_tool_calls", json!(true)),
        ("/tool_choice", json!("required")),
        ("/tools", json!([{"type":"web_search"}])),
    ] {
        let mut edited = next.clone();
        *edited.pointer_mut(path).unwrap() = value;
        full(edited, &prior);
    }
    // The same prepared wire shape is not proof that Relay inserted the item.
    first["input"] = json!([declaration, user]);
    full(next.clone(), &checkpoint(first.clone()));
    first["input"] = json!([user]);
    first["tools"] = json!([{"type":"namespace","name":"files","tools":[tool]}]);
    let root_only = checkpoint(first);
    let planned = prepare(next).plan(Some(&root_only));
    assert!(planned.full_request_reason.is_none());
    assert!(planned.state.catalog_disabled);
}

#[test]
fn text_only_delta_requires_the_approved_public_history_and_identical_non_tool_settings() {
    let declaration = json!({"type":"additional_tools","role":"developer","tools":[]});
    let developer = json!({"role":"developer","content":"client rule"});
    let call = json!({"type":"function_call","name":"info","call_id":"a","arguments":"{}"});
    let result = json!({"type":"function_call_output","call_id":"a","output":"synthetic"});
    let visible = json!({"type":"message","role":"assistant","content":[]});
    let output = json!({"type":"message","role":"assistant","content":"reply"});
    let response = json!({"id":"prior","status":"completed","output":[output]});
    let mut prior = request(json!([
        declaration, {"role":"developer","content":"index"}, developer,
        declaration, call, result, {"type":"function_call_output","call_id":"private"}
    ]));
    prior["parallel_tool_calls"] = json!(true);
    prior["tools"] = json!([{"type":"web_search"}]);
    let mut catalog = Catalog(CatalogReplay::new(&json!([{"name":"info"}])));
    catalog.0.generated_declaration(3);
    catalog
        .0
        .record_lookup(6, Some("hidden"), [([1; 32], [2; 32])], true);
    let mut checkpoint = planner::parse(&serde_json::to_vec(&prior).unwrap())
        .unwrap()
        .with_diagnostics(true, None)
        .plan_catalog(None, Some(&catalog), None)
        .state
        .complete(&response)
        .unwrap();
    let approval = CatalogCheckpointApproval::default();
    checkpoint.catalog_approval = Some(approval.clone());
    let suffix = json!({"role":"user","content":"next"});
    let mut next = request(json!([developer, call, result, visible, output, suffix]));
    next["tools"] = json!([]);
    next["parallel_tool_calls"] = json!(false);
    next["tool_choice"] = json!("auto");
    let check = |body: &Value| plan(body, Some(&checkpoint));
    approval.clone().approve_lookup();
    assert_eq!(
        check(&next).full_request_reason,
        Some(FullRequestReason::SocketCheckpointUnavailable)
    );
    approval.approve();
    let unconfirmed = check(&next);
    assert_eq!(
        unconfirmed.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    let evidence = unconfirmed.input_comparison.unwrap();
    assert_eq!(
        evidence.history_rejection,
        Some(SocketHistoryRejection::LookupReceipt)
    );
    assert!(evidence.public_input.is_none());
    catalog.0.confirm(&response, std::slice::from_ref(&visible));
    let planned = check(&next);
    assert!(planned.state.catalog_disabled);
    assert!(planned.state.catalog_tools.is_empty());
    assert!(planned.full_request_reason.is_none());
    let wire: Value = serde_json::from_str(&planned.payload).unwrap();
    assert_eq!(wire["previous_response_id"], "prior");
    assert_eq!(wire["input"], json!([suffix]));
    assert_eq!(wire["tool_choice"], "none");
    assert_eq!(wire["tools"], json!([]));
    assert_eq!(wire["parallel_tool_calls"], false);
    let unobserved = planner::parse_observed(&serde_json::to_vec(&next).unwrap(), false)
        .unwrap()
        .plan(Some(&checkpoint));
    assert_eq!(unobserved.payload, planned.payload);
    for (path, value) in [
        ("/input/0/content", json!("different rule")),
        ("/input/1/arguments", json!("changed")),
        ("/input/2/output", json!("changed")),
        ("/input/3/content", json!("different visible item")),
        ("/input/4/content", json!("different output")),
        ("/input/5", declaration),
        (
            "/input/5",
            json!({"type":"configuration_update","tool_choice":"required"}),
        ),
        ("/reasoning/effort", json!("medium")),
        ("/tools", json!([{"type":"web_search"}])),
        ("/tool_choice", json!("required")),
    ] {
        let mut altered = next.clone();
        *altered.pointer_mut(path).unwrap() = value;
        let fallback = check(&altered);
        assert!(fallback.full_request_reason.is_some(), "{path}");
        let comparison = fallback.input_comparison.unwrap();
        let public = comparison.public_input.unwrap();
        assert_eq!((public.previous_items, public.previous_generated), (3, 1));
        match path {
            "/input/0/content" | "/input/1/arguments" | "/input/2/output" => {
                assert_eq!(
                    comparison.history_rejection,
                    Some(SocketHistoryRejection::PriorInput)
                );
                assert_eq!(public.content_differences, 1);
            }
            "/input/3/content" => {
                assert_eq!(
                    comparison.history_rejection,
                    Some(SocketHistoryRejection::VisibleLookupOutput)
                );
                assert!(public.first_difference.is_none());
            }
            _ => assert!(comparison.history_rejection.is_none(), "{path}"),
        }
        let wire: Value = serde_json::from_str(&fallback.payload).unwrap();
        assert!(wire.get("previous_response_id").is_none());
        assert_eq!(wire["input"], altered["input"]);
        assert_eq!(wire["tool_choice"], altered["tool_choice"]);
    }
}

#[test]
fn client_developer_items_are_not_headers_and_debug_cannot_reconstruct_old_proofs() {
    let body = request(json!([
        {"role":"developer","content":"synthetic index"},
        {"role":"user","content":"unchanged"}
    ]));
    let (checkpoint, mut next, _) = continued_request(&body);
    next["input"][0]["content"] = json!("edited");
    let comparison = plan(&next, Some(&checkpoint)).input_comparison.unwrap();
    assert_eq!(comparison.previous_catalog_header_items, 0);
    assert_eq!(comparison.current_catalog_header_items, 0);
    assert_eq!(comparison.shared_after_catalog_headers, 0);
    assert_eq!(comparison.boundary, Some(SocketInputBoundary::ItemChanged));
    assert_eq!(comparison.matching_after_boundary, Some(1));
    let unobserved = planner::parse_observed(&serde_json::to_vec(&body).unwrap(), false)
        .unwrap()
        .plan(None)
        .state
        .complete(&json!({"id":"prior","status":"completed","output":[next["input"][2]]}))
        .unwrap();
    assert!(plan(&next, Some(&unobserved)).input_comparison.is_none());
}

#[test]
fn input_boundary_reports_a_marker_or_shorter_input_without_authorizing_replay() {
    let body = request(json!([
        {"type":"message","role":"assistant","id":"synthetic","status":"completed","content":[]},
        {"role":"user","content":"private input"}
    ]));
    let (checkpoint, mut next, _) = continued_request(&body);
    next["input"][0].as_object_mut().unwrap().remove("status");
    let changed = plan(&next, Some(&checkpoint));
    let comparison = changed.input_comparison.unwrap();
    assert_eq!(
        comparison.boundary,
        Some(SocketInputBoundary::MarkersChanged)
    );
    assert_eq!(comparison.matching_after_boundary, Some(1));
    assert_eq!(
        changed.full_request_reason,
        Some(FullRequestReason::SocketHistoryChanged)
    );
    assert!(
        !serde_json::to_string(&comparison)
            .unwrap()
            .contains("private")
    );
    next["input"] = json!([body["input"][0]]);
    let shortened = plan(&next, Some(&checkpoint)).input_comparison.unwrap();
    assert_eq!(shortened.boundary, Some(SocketInputBoundary::Shorter));
    assert_eq!(shortened.matching_after_boundary, Some(0));
}

#[test]
fn tracing_exception_does_not_hide_semantic_unknown_or_malformed_settings() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let (checkpoint, next, _) = continued_request(&body);
    for (field, value) in [
        ("client_metadata", json!({"turn":1})),
        ("client_metadata", json!([])),
        ("client_metadata", json!("invalid")),
        ("metadata", json!({"source":"synthetic"})),
        ("instructions", json!("synthetic changed instructions")),
        ("prompt_cache_key", json!("synthetic changed key")),
        ("reasoning", json!({"effort":"low"})),
        ("tools", json!([{"type":"function","name":"lookup"}])),
        ("service_tier", json!("priority")),
        ("synthetic_extension", json!(true)),
    ] {
        let mut changed = next.clone();
        changed["client_metadata"] = json!({"turn":"synthetic changed tracing"});
        changed[field] = value;
        let planned = plan(&changed, Some(&checkpoint));
        assert_eq!(
            planned.full_request_reason,
            Some(FullRequestReason::SocketSettingsChanged),
            "{field}"
        );
        let encoded: Value = serde_json::from_str(&planned.payload).unwrap();
        assert!(encoded.get("previous_response_id").is_none());
        assert_eq!(encoded["input"], changed["input"]);
        assert_eq!(encoded[field], changed[field]);
    }
}

#[test]
fn delivery_obfuscation_changes_keep_current_wire_options_and_delta() {
    let plain = request(json!([{"role":"user","content":"synthetic"}]));
    for previous in [
        None,
        Some(json!({})),
        Some(json!({"include_obfuscation":true})),
        Some(json!({"include_obfuscation":false})),
    ] {
        let mut body = plain.clone();
        if let Some(options) = previous {
            body["stream_options"] = options;
        }
        let (checkpoint, next, new_input) = continued_request(&body);
        for current in [
            None,
            Some(json!({})),
            Some(json!({"include_obfuscation":true})),
            Some(json!({"include_obfuscation":false})),
        ] {
            let mut next = next.clone();
            next.as_object_mut().unwrap().remove("stream_options");
            if let Some(options) = current {
                next["stream_options"] = options;
            }
            let planned = plan(&next, Some(&checkpoint));
            assert_eq!(planned.full_request_reason, None);
            let encoded: Value = serde_json::from_str(&planned.payload).unwrap();
            assert_eq!(encoded["previous_response_id"], "first");
            assert_eq!(encoded["input"], json!([new_input]));
            assert_eq!(encoded.get("stream_options"), next.get("stream_options"));
        }
    }
}

#[test]
fn unknown_and_malformed_stream_options_still_require_full_history() {
    let body = request(json!([{"role":"user","content":"synthetic"}]));
    let (checkpoint, next, _) = continued_request(&body);
    for options in [
        json!({"include_obfuscation":"invalid"}),
        json!({"include_obfuscation":null}),
        json!({"include_obfuscation":true,"synthetic_extension":true}),
        json!([]),
        Value::Null,
    ] {
        let mut next = next.clone();
        next["stream_options"] = options;
        let planned = plan(&next, Some(&checkpoint));
        assert_eq!(
            planned.full_request_reason,
            Some(FullRequestReason::SocketSettingsChanged)
        );
        let encoded: Value = serde_json::from_str(&planned.payload).unwrap();
        assert_eq!(encoded["input"], next["input"]);
        assert_eq!(encoded["stream_options"], next["stream_options"]);
    }
    let mut body = body;
    body["stream_options"] = json!({"include_obfuscation":true,"synthetic_extension":1});
    let (checkpoint, mut next, new_input) = continued_request(&body);
    next["stream_options"]["include_obfuscation"] = json!(false);
    let encoded: Value = serde_json::from_str(&plan(&next, Some(&checkpoint)).payload).unwrap();
    assert_eq!(encoded["input"], json!([new_input]));
    next["stream_options"]["synthetic_extension"] = json!(2);
    assert_eq!(
        plan(&next, Some(&checkpoint)).full_request_reason,
        Some(FullRequestReason::SocketSettingsChanged)
    );
}

#[test]
fn explicit_false_prewarm_matches_default_without_changing_generation() {
    let plain = request(json!([{"role":"user","content":"synthetic"}]));
    for previous in [None, Some(json!({})), Some(json!({"prewarm":false}))] {
        let mut body = plain.clone();
        if let Some(options) = previous {
            body["prompt_cache_options"] = options;
        }
        let (checkpoint, next, new_input) = continued_request(&body);
        for current in [None, Some(json!({})), Some(json!({"prewarm":false}))] {
            let mut next = next.clone();
            next.as_object_mut().unwrap().remove("prompt_cache_options");
            if let Some(options) = current {
                next["prompt_cache_options"] = options;
            }
            let planned = plan(&next, Some(&checkpoint));
            assert_eq!(planned.full_request_reason, None);
            let encoded: Value = serde_json::from_str(&planned.payload).unwrap();
            assert_eq!(encoded["previous_response_id"], "first");
            assert_eq!(encoded["input"], json!([new_input]));
            assert_eq!(
                encoded.get("prompt_cache_options"),
                next.get("prompt_cache_options")
            );
            assert!(encoded.get("generate").is_none());
        }
    }
}

#[test]
fn completed_zero_output_warmup_can_generate_with_no_new_input() {
    for input in [json!([]), json!([{"role":"user","content":"synthetic"}])] {
        let mut body = request(input);
        body["prompt_cache_options"] = json!({"prewarm":true,"ttl":"30m"});
        let checkpoint = plan(&body, None)
            .state
            .complete(&json!({"id":"synthetic-warmup","status":"completed","output":[]}))
            .unwrap();
        for next_options in [json!({"ttl":"30m"}), json!({"prewarm":false,"ttl":"30m"})] {
            let mut next = body.clone();
            next["prompt_cache_options"] = next_options;
            let planned = plan(&next, Some(&checkpoint));
            assert_eq!(planned.full_request_reason, None);
            let encoded: Value = serde_json::from_str(&planned.payload).unwrap();
            assert_eq!(encoded["previous_response_id"], "synthetic-warmup");
            assert_eq!(encoded["input"], json!([]));
            assert!(encoded.get("generate").is_none());
            assert!(
                planned
                    .state
                    .complete(&json!({"id":"synthetic-empty-generation",
                    "status":"completed","output":[]}))
                    .is_none()
            );
        }
        let repeated = plan(&body, Some(&checkpoint));
        assert_eq!(
            repeated.full_request_reason,
            Some(FullRequestReason::SocketNoNewInput)
        );
        let mut changed = body.clone();
        changed
            .as_object_mut()
            .unwrap()
            .remove("prompt_cache_options");
        changed["reasoning"]["effort"] = json!("low");
        assert_eq!(
            plan(&changed, Some(&checkpoint)).full_request_reason,
            Some(FullRequestReason::SocketSettingsChanged)
        );
    }
}
