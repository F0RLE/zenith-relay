use super::*;
use crate::scheduler::rotation::SharedRequestBudget;

fn request() -> Value {
    json!({"model":"synthetic","tools":(0..30).map(|i| json!({"type":"function","name":format!("tool_{i}"),
        "description":"Synthetic searchable description. ".repeat(40),
        "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}
    })).collect::<Vec<_>>(),"input":[{"role":"user","content":"Synthetic input"}]})
}

fn prepare(request: &Value, budget: usize) -> (Value, Option<DiscoverySession>) {
    let mut upstream = request.clone();
    crate::providers::chatgpt::prepare_siwc_request(&mut upstream).unwrap();
    let budget = SharedRequestBudget::for_incoming_request(budget);
    let Some(selected) = CatalogRequest::select(request, &budget) else {
        return (upstream, None);
    };
    let (
        _,
        PreparedDiscovery {
            body,
            session,
            relay_prefix_items,
        },
    ) = selected
        .prepare_dispatch(&upstream, &budget, &mut ToolUseDiagnostics::default())
        .unwrap();
    assert_eq!(
        relay_prefix_items == 2,
        body["input"][1]["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("Relay local tool catalog."))
    );
    (body, session)
}

fn native_wire_tool_count(body: &Value) -> usize {
    // SIWC moves native definitions into additional_tools. Inspect its wire
    // declarations, not the BPS client's explicit-root authorization policy.
    declared_tools(body.get("tools")).unwrap().len()
        + body["input"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"] == "additional_tools")
            .map(|item| declared_tools(item.get("tools")).unwrap().len())
            .sum::<usize>()
}

fn lookup_response(round: usize, arguments: Value) -> Value {
    json!({"id":format!("resp_{round}"),"status":"completed","output":[{
        "type":"function_call","id":format!("fc_{round}"),"call_id":format!("call_{round}"),
        "name":NATIVE_LOOKUP,"arguments":arguments.to_string(),"status":"completed"
    }]})
}

#[test]
fn native_catalog_never_changes_forced_or_restricted_tool_choice() {
    let request = request();
    assert!(eligible_tools(&request).is_some());
    for choice in [
        json!("none"),
        json!("required"),
        json!({"type":"function","name":"tool_0"}),
        json!({"type":"allowed_tools","mode":"auto","tools":[{"type":"function","name":"tool_0"}]}),
    ] {
        let mut request = request.clone();
        request["tool_choice"] = choice;
        assert!(eligible_tools(&request).is_none());
    }
    let mut collision = request.clone();
    collision["tools"][0]["name"] = json!(NATIVE_LOOKUP);
    assert!(eligible_tools(&collision).is_none());
    let mut small = request;
    small["tools"].as_array_mut().unwrap().truncate(2);
    assert!(eligible_tools(&small).is_none());
}

#[test]
fn native_catalog_declines_historical_helper_name_collisions() {
    for item in [
        json!({"type":"additional_tools","role":"developer","tools":[{
            "type":"function","name":NATIVE_LOOKUP,"parameters":{"type":"object"}
        }]}),
        json!({"type":"additional_tools","role":"developer","tools":[{
            "type":"custom","name":NATIVE_LOOKUP,"format":{"type":"text"}
        }]}),
        json!({"type":"function_call","name":NATIVE_LOOKUP,"call_id":"synthetic-old-call","arguments":"{}"}),
        json!({"type":"custom_tool_call","name":NATIVE_LOOKUP,"call_id":"synthetic-old-call","input":"Synthetic client operation"}),
    ] {
        let mut request = request();
        request["input"].as_array_mut().unwrap().insert(0, item);
        assert!(eligible_tools(&request).is_none());
        let mut native = request.clone();
        crate::providers::chatgpt::prepare_siwc_request(&mut native).unwrap();
        let (body, session) = prepare(&request, 8);
        assert!(session.is_none());
        assert_eq!(body, native);
    }
}

#[test]
fn native_catalog_does_not_confuse_namespaced_calls_or_text_with_the_helper() {
    let mut request = request();
    request["input"].as_array_mut().unwrap().extend([
        json!({"role":"user","content":"Mention relay_catalog in an explanation"}),
        json!({"type":"additional_tools","role":"developer","tools":[{
            "type":"namespace","name":"synthetic_client","tools":[{
                "type":"function","name":NATIVE_LOOKUP,"parameters":{"type":"object"}
            }]
        }]}),
        json!({"type":"function_call","name":NATIVE_LOOKUP,"namespace":"synthetic_client", "call_id":"synthetic-namespaced","arguments":"{}"}),
    ]);
    assert!(eligible_tools(&request).is_some());
    request["tools"].as_array_mut().unwrap().push(json!({
        "type":"namespace","name":"synthetic_client","tools":[{
            "type":"function","name":NATIVE_LOOKUP,"parameters":{"type":"object"}
        }]
    }));
    assert!(eligible_tools(&request).is_some());
}

#[test]
fn native_catalog_moves_history_and_keeps_the_pre_normalization_stream_choice() {
    let budget = SharedRequestBudget::for_incoming_request(8);
    for stream in [None, Some(false), Some(true)] {
        let mut original = request();
        if let Some(flag) = stream {
            original["stream"] = json!(flag);
        }
        original["input"][0]["content"] = json!("synthetic history ".repeat(32_000));
        let selected = CatalogRequest::select(&original, &budget).unwrap();
        let content = |v: &Value, i: usize| v["input"][i]["content"].as_str().unwrap().as_ptr();
        let before = content(&selected.original, 0);
        let mut fallback = original.clone();
        crate::providers::chatgpt::prepare_siwc_request(&mut fallback).unwrap();
        let (client_stream, prepared) = selected
            .prepare_dispatch(&fallback, &budget, &mut ToolUseDiagnostics::default())
            .unwrap();
        assert_eq!(client_stream, stream == Some(true));
        assert!(prepared.session.is_some());
        let index = prepared.relay_prefix_items;
        assert_eq!(content(&prepared.body, index), before);
        assert_eq!(prepared.body["input"][index], original["input"][0]);
        assert_eq!(prepared.body["stream"], true);
    }
}

#[test]
fn native_catalog_falls_back_without_budget_and_keeps_warmup_out_of_discovery() {
    let request = request();
    let (body, session) = prepare(&request, 1);
    assert!(session.is_none());
    assert_eq!(native_wire_tool_count(&body), 30);
    assert!(!body.to_string().contains(NATIVE_LOOKUP));
    let mut warmup = request;
    warmup["generate"] = json!(false);
    let (body, session) = prepare(&warmup, 8);
    assert!(session.is_none());
    assert_eq!(body["prompt_cache_options"]["prewarm"], true);
    assert!(body.get("generate").is_none());
    assert_eq!(native_wire_tool_count(&body), 1);
}

#[test]
fn native_catalog_recovers_bad_lookups_but_bounds_rounds_and_bytes() {
    let (mut body, session) = prepare(&request(), 16);
    let mut session = session.unwrap();
    for round in 0..8 {
        let reply = lookup_response(round, json!({"names":["not_available"]}));
        assert!(session.advance(&reply, &mut body).unwrap());
        assert!(
            body["input"].as_array().unwrap().last().unwrap()["output"]
                .as_str()
                .unwrap()
                .contains("invalid_catalog_lookup")
        );
    }
    assert!(
        session
            .advance(&lookup_response(8, json!({"names":["tool_0"]})), &mut body)
            .is_err()
    );
    let (mut body, session) = prepare(&request(), 16);
    let mut session = session.unwrap();
    session.continuation_bytes = MAX_CONTINUATION_BYTES;
    assert!(
        session
            .advance(&lookup_response(0, json!({"names":["tool_0"]})), &mut body)
            .is_err()
    );
}

#[test]
fn native_catalog_batches_known_names_and_classifies_lookup_rounds() {
    let (mut body, session) = prepare(&request(), 8);
    let mut session = session.unwrap();
    session.rendered_schema_bytes = Some(0);
    let instruction = body["input"][1]["content"].as_str().unwrap();
    assert!(
        instruction.contains("load all missing tools you can identify in one relay_catalog call")
    );

    for (round, (args, expected)) in [
        (
            json!({"names":["tool_0","tool_1","tool_0"]}),
            CatalogLookupDiagnostics {
                exact_calls: 1,
                newly_loaded_tools: 2,
                ..Default::default()
            },
        ),
        (
            json!({"query":"tool_1","limit":1}),
            CatalogLookupDiagnostics {
                search_calls: 1,
                already_available_calls: 1,
                ..Default::default()
            },
        ),
        (
            json!({"query":"zxyq39absentword"}),
            CatalogLookupDiagnostics {
                search_calls: 1,
                no_match_calls: 1,
                ..Default::default()
            },
        ),
        (
            json!({"names":["not_available"]}),
            CatalogLookupDiagnostics {
                invalid_calls: 1,
                invalid_reasons: BTreeMap::from([(CatalogLookupIssue::UnknownName, 1)]),
                ..Default::default()
            },
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let reply = lookup_response(round, args);
        assert!(session.advance(&reply, &mut body).unwrap());
        let observed = session.native.as_mut().unwrap().lookup_observation.take();
        assert_eq!(observed, Some(expected));
        assert_eq!(native_wire_tool_count(&body), 3);
    }
}

#[test]
fn native_catalog_rejects_ambiguous_inputs_with_only_fixed_diagnostics() {
    use CatalogLookupIssue::*;
    let tools = eligible_tools(&request()).unwrap();
    for (args, expected) in [
        ("{", InvalidJson),
        (r#"{"query":"x","query":"y"}"#, DuplicateField),
        ("[]", NotObject),
        (r#"{"synthetic_private":true}"#, UnknownField),
        (r#"{"names":["tool_0"],"limit":3}"#, MixedForms),
        (r#"{"query":"x","names":[]}"#, MixedForms),
        ("{}", MissingSelector),
        (r#"{"names":[null]}"#, InvalidNames),
        (r#"{"names":["tool_1","synthetic_private"]}"#, UnknownName),
        (r#"{"query":" "}"#, InvalidQuery),
        (r#"{"query":"x","limit":9}"#, InvalidLimit),
    ] {
        let issue = native_lookup(&tools, &json!(args)).unwrap_err();
        assert_eq!(issue, expected);
        assert!(!correction(issue).contains("synthetic_private"));
    }
    let (mut body, session) = prepare(&request(), 8);
    let mut session = session.unwrap();
    session.rendered_schema_bytes = Some(0);
    let mut response = lookup_response(0, json!({"names":["synthetic_private"]}));
    let mut other = lookup_response(1, json!({}));
    other["output"][0]["arguments"] = json!("{");
    response["output"]
        .as_array_mut()
        .unwrap()
        .push(other["output"][0].take());
    assert!(session.advance(&response, &mut body).unwrap());
    let observation = session.native.unwrap().lookup_observation.unwrap();
    assert_eq!(observation.invalid_calls, 2);
    let exported = serde_json::to_value(observation).unwrap();
    assert_eq!(
        exported["invalidReasons"],
        json!({"unknown_name":1,"invalid_json":1})
    );
    assert!(!exported.to_string().contains("synthetic_private"));
    assert_eq!(native_wire_tool_count(&body), 1);
}

#[test]
fn native_catalog_reports_available_tools_without_redeclaring_explicit_schemas() {
    let mut request = request();
    let explicit = request["tools"][0].clone();
    request["input"]
        .as_array_mut()
        .unwrap()
        .insert(0, additional(vec![explicit]));
    let (mut body, session) = prepare(&request, 8);
    let mut session = session.unwrap();
    let native = session.native.as_ref().unwrap();
    let inherited = &session.tools[1];
    let (key, proof) = (
        SocketCatalogTools::key(&inherited.name, None),
        native.proof(inherited),
    );
    observe_dispatch_tools(
        &mut session,
        Some(SocketCatalogTools::from_proofs([(key, proof)])),
    );
    assert_eq!(inherited_count(&session), 1);

    let initial_len = body["input"].as_array().unwrap().len();
    let reply = lookup_response(0, json!({"names":["tool_0","tool_1","tool_2"]}));
    assert!(session.advance(&reply, &mut body).unwrap());
    let input = body["input"].as_array().unwrap();
    assert_eq!(input.len(), initial_len + 3);
    let result: Value =
        serde_json::from_str(input[initial_len + 1]["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        result,
        json!({"loaded":["tool_2"],"already_available":["tool_0","tool_1"]})
    );
    // Inherited definitions may still be needed if this round is sent in full.
    assert_eq!(
        input[initial_len + 2]["tools"],
        json!([request["tools"][1], request["tools"][2]])
    );

    let initial_len = input.len();
    let reply = lookup_response(1, json!({"names":["tool_0","tool_1","tool_2"]}));
    assert!(session.advance(&reply, &mut body).unwrap());
    let input = body["input"].as_array().unwrap();
    assert_eq!(input.len(), initial_len + 2);
    let result: Value =
        serde_json::from_str(input.last().unwrap()["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        result,
        json!({"loaded":[],"already_available":["tool_0","tool_1","tool_2"]})
    );
}

#[test]
fn native_catalog_preserves_prefix_media_and_loads_history_before_calls() {
    let mut request = request();
    request["input"].as_array_mut().unwrap().extend([
        json!({"type":"function_call","name":"tool_2","call_id":"historical","arguments":"{\"path\":\"synthetic\"}"}),
        json!({"type":"function_call_output","call_id":"historical","output":"synthetic"}),
        json!({"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,c3ludGhldGlj"}]})
    ]);
    let (first, _) = prepare(&request, 8);
    let input = first["input"].as_array().unwrap();
    let call = input
        .iter()
        .position(|item| item["call_id"] == "historical")
        .unwrap();
    assert_eq!(input[call - 1]["tools"][0]["name"], "tool_2");
    assert_eq!(input.last(), request["input"].as_array().unwrap().last());
    request["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"Another synthetic turn"}));
    let (second, _) = prepare(&request, 8);
    assert_eq!(
        &second["input"].as_array().unwrap()[..input.len()],
        input.as_slice()
    );
}

#[test]
fn native_catalog_rejects_duplicate_call_ids_and_hides_unfinished_calls() {
    let (mut body, session) = prepare(&request(), 8);
    let mut session = session.unwrap();
    let reply = lookup_response(0, json!({"query":"tool_0","limit":1}));
    assert!(session.advance(&reply, &mut body).unwrap());
    assert!(session.advance(&reply, &mut body).is_err());
    let mut incomplete = lookup_response(1, json!({"names":["tool_1"]}));
    incomplete["status"] = json!("incomplete");
    assert!(!session.advance(&incomplete, &mut body).unwrap());
    session.finish(&mut incomplete);
    assert!(incomplete["output"].as_array().unwrap().is_empty());
}

#[test]
fn native_catalog_does_not_turn_an_empty_generation_into_a_success() {
    let (mut body, session) = prepare(&request(), 8);
    let mut session = session.unwrap();
    let empty = json!({"id":"resp_empty","status":"completed","output":[],
        "usage":{"input_tokens":24,"output_tokens":0}});
    assert!(session.advance(&empty, &mut body).is_err());
}
