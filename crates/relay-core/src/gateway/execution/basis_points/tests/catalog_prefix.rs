use super::*;

fn tool(name: &str, minimum: i64) -> Value {
    json!({"type":"function","name":name,"parameters":{"type":"object",
        "properties":{"value":{"type":"integer","minimum":minimum}},"required":["value"],"additionalProperties":false}})
}

#[test]
fn changing_root_overrides_preserves_explicit_catalog_history() {
    let mut request = json!({"model":"synthetic","tools":[tool("first",1)],
        "input":[{"type":"additional_tools","tools":[tool("historical",1)]},
            {"role":"user","content":"Synthetic history"},{"role":"assistant","content":"Synthetic answer"}]});
    let baseline = prepare_request(&request).unwrap();
    request["tools"] = json!([tool("second", 9)]);
    let changed = prepare_request(&request).unwrap();
    assert_eq!(
        &baseline["input"].as_array().unwrap()[..4],
        &changed["input"].as_array().unwrap()[..4]
    );
    let current = changed["input"][4]["content"][0]["text"].as_str().unwrap();
    assert!(current.contains("second"));
    assert!(!current.contains("first"));
    let selected = super::super::catalog::client_tools(&request).unwrap();
    assert!(super::super::catalog::tool_spec(&selected, "first").is_none());
}

#[test]
fn empty_current_catalog_keeps_history_and_appends_a_no_tools_guard() {
    for mode in ["compact", "discovery", "full", "auto"] {
        for declaration in ["additional_tools", "tool_search_output"] {
            let mut request = json!({"model":"synthetic","relay_bps_tool_catalog":mode,
                "instructions":"Keep established result ordering.",
                "input":[{"type":declaration,"tools":[tool("historical",1)]},
                    {"role":"user","content":"Synthetic continuation"}]});
            let call = serde_json::to_vec(&json!({"status":"completed","output":[{
                "type":"function_call","name":"run_officejs","call_id":"call_synthetic",
                "arguments":json!({"references":["historical"],"code":"{\"value\":1}"}).to_string()
            }]}))
            .unwrap();
            assert!(translate_response(&call, &request).is_ok());
            let before = prepare_request(&request).unwrap();
            let before = before["input"].as_array().unwrap();
            request["tools"] = json!([]);
            let prepared = prepare_request(&request).unwrap();
            let input = prepared["input"].as_array().unwrap();
            assert_eq!(&before[..4], &input[..4], "{mode}/{declaration}");
            assert_eq!(input.len(), 5);
            let guard = input[4]["content"][0]["text"].as_str().unwrap();
            assert!(guard.contains("No client tools are permitted this turn"));

            assert!(translate_response(&call, &request).is_err());
            request["tool_choice"] = json!({"type":"function","name":"historical"});
            assert_eq!(
                prepare_request(&request).unwrap_err().parameter(),
                Some("tool_choice")
            );
        }
    }
}

#[test]
fn history_without_client_declarations_uses_the_text_only_prologue() {
    let mut request = json!({"model":"synthetic","tools":[],"input":[
        {"type":"additional_tools","tools":[]},
        {"type":"tool_search_output","tools":[{"type":"web_search"}]},
        {"role":"user","content":"Synthetic text request"}
    ]});
    let prepared = prepare_request(&request).unwrap();
    assert_eq!(prepared["input"].as_array().unwrap().len(), 2);
    let prologue = prepared["input"][0]["content"][0]["text"].as_str().unwrap();
    assert!(prologue.contains("Return the answer as assistant text"));
    assert!(!prologue.contains("run_officejs"));

    request["tools"] = json!([tool("current", 1)]);
    let prepared = prepare_request(&request).unwrap();
    let input = prepared["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert!(
        !input[0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Current client tool catalog")
    );
    assert!(
        input[2]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Current client tool catalog")
    );
}

#[test]
fn appended_declarations_keep_their_history_position_and_current_schema_wins() {
    for mode in ["compact", "discovery", "full", "auto"] {
        for declaration in ["additional_tools", "tool_search_output"] {
            let mut request = json!({"model":"synthetic","relay_bps_tool_catalog":mode,"input":[
                {"type":declaration,"tools":[tool("first",1)]},
                {"role":"user","content":"Synthetic history"}]});
            let baseline = prepare_request(&request).unwrap();
            request["input"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":declaration,"tools":[tool("first",9),tool("second",1)]}));
            let changed = prepare_request(&request).unwrap();
            assert_eq!(
                &baseline["input"].as_array().unwrap()[..3],
                &changed["input"].as_array().unwrap()[..3],
                "{mode}/{declaration}"
            );
            assert!(
                changed["input"][3]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("second")
            );
            let tools = super::super::catalog::client_tools(&request).unwrap();
            let first = super::super::catalog::tool_spec(&tools, "first").unwrap();
            assert_eq!(
                first.spec["parameters"]["properties"]["value"]["minimum"],
                9
            );
            request["tool_choice"] = json!("none");
            assert!(super::super::catalog::selected_tools(&request, &tools).is_empty());
        }
    }
}

#[test]
fn stable_preloads_keep_history_reusable_across_tool_calls_and_restrictions() {
    use super::super::{discovery::DiscoverySession, translate_response};
    use crate::usage::RequestContextSize;

    let mut request = json!({
        "model":"synthetic","instructions":"Keep established result ordering.",
        "relay_bps_tool_catalog":"discovery","reasoning":{"effort":"high"},
        "tools":[tool("eager_sample",1),tool("on_demand",1)],
        "input":[
            {"role":"user","content":"Synthetic history. ".repeat(8192)},
            {"role":"assistant","content":"Synthetic prior reply."},
            {"role":"developer","content":"This mid-history instruction must remain in place."},
            {"role":"user","content":"Read the synthetic record."}
        ]
    });
    request["tools"][0]["defer_loading"] = json!(false);
    let first = prepare_request(&request).unwrap();
    let reasoning = json!({"type":"reasoning","id":"rs_synthetic",
        "encrypted_content":"opaque-synthetic-state","summary":[]});
    let upstream_response = json!({"status":"completed","output":[reasoning,{
        "type":"function_call","id":"fc_synthetic","call_id":"call_synthetic",
        "name":"run_officejs","status":"completed",
        "arguments":json!({"references":["eager_sample"],"code":"{\"value\":1}"}).to_string()
    }]});
    let client_response: Value = serde_json::from_slice(
        &translate_response(&serde_json::to_vec(&upstream_response).unwrap(), &request).unwrap(),
    )
    .unwrap();
    assert_eq!(client_response["output"][0], reasoning);
    let call = &client_response["output"][1];
    assert_eq!(call["name"], "eager_sample");
    assert_eq!(call["call_id"], "call_synthetic");
    let result = json!({"type":"function_call_output","call_id":call["call_id"],"output":"Synthetic result"});
    request["input"].as_array_mut().unwrap().extend([
        reasoning.clone(),
        call.clone(),
        result,
        json!({"role":"user","content":"Use the result in the next turn."}),
    ]);
    let next = prepare_request(&request).unwrap();
    let first_items = first["input"].as_array().unwrap();
    let next_items = next["input"].as_array().unwrap();
    let prefix = first_items[1]["content"][0]["text"].as_str().unwrap();
    assert!(prefix.contains("Loaded tool contracts"));
    assert!(prefix.contains("- eager_sample (function)"));
    assert!(!prefix.contains("- on_demand (function)"));
    let old_history_end = first_items.len();
    assert_eq!(first_items, &next_items[..old_history_end]);
    assert_eq!(next_items[old_history_end], reasoning);
    assert_eq!(next_items[old_history_end + 1]["call_id"], "call_synthetic");
    assert_eq!(next_items[old_history_end + 2]["call_id"], "call_synthetic");
    assert_eq!(
        next_items[old_history_end + 2]["output"],
        "Synthetic result"
    );

    let placement = RequestContextSize::capture_bps_upstream(&next)
        .instruction_placement
        .unwrap();
    assert_eq!(placement.trailing_bytes, 0);

    let mut denied_response = upstream_response;
    denied_response["output"][1]["call_id"] = json!("call_denied");
    let denied = serde_json::to_vec(&denied_response).unwrap();
    request["tool_choice"] = json!({"type":"function","name":"on_demand"});
    let restricted = prepare_request(&request).unwrap();
    let restricted_items = restricted["input"].as_array().unwrap();
    assert_eq!(next_items, &restricted_items[..next_items.len()]);
    let new_contract = restricted_items[next_items.len()]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(new_contract.contains("- on_demand (function)"));
    assert!(!new_contract.contains("- eager_sample (function)"));
    assert!(DiscoverySession::new(&request, true).unwrap().is_some());
    assert_eq!(
        translate_response(&denied, &request)
            .unwrap_err()
            .parameter(),
        Some("output.run_officejs.tool_choice")
    );

    request["tool_choice"] = json!("none");
    let text_only = prepare_request(&request).unwrap();
    let text_items = text_only["input"].as_array().unwrap();
    assert_eq!(next_items, &text_items[..next_items.len()]);
    assert_eq!(text_items.len(), next_items.len() + 1);
    assert!(DiscoverySession::new(&request, true).unwrap().is_none());
    assert_eq!(
        translate_response(&denied, &request)
            .unwrap_err()
            .parameter(),
        Some("output.run_officejs.tool_choice")
    );
    let final_response = json!({"status":"completed","output":[
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Ready."}]}
    ]});
    let answer: Value = serde_json::from_slice(
        &translate_response(&serde_json::to_vec(&final_response).unwrap(), &request).unwrap(),
    )
    .unwrap();
    assert_eq!(answer["output"][0]["content"][0]["text"], "Ready.");
}
