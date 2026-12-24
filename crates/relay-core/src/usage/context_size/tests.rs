use super::*;
use serde_json::json;

mod composition;
mod performance;

#[test]
fn all_protocols_separate_instructions_history_and_tools_without_mutation() {
    let requests = [
        json!({"instructions":"synthetic policy","input":"hello","tools":[{"type":"function","name":"fixture","parameters":{"type":"object"}}]}),
        json!({"messages":[{"role":"system","content":"synthetic policy"},{"role":"user","content":"hello"}],"tools":[{"type":"function","function":{"name":"fixture","parameters":{"type":"object"}}}]}),
        json!({"system":[{"type":"text","text":"synthetic policy"}],"messages":[{"role":"user","content":"hello"}],"tools":[{"name":"fixture","input_schema":{"type":"object"}}]}),
        json!({"systemInstruction":{"parts":[{"text":"synthetic policy"}]},"contents":[{"role":"user","parts":[{"text":"hello"}]}],"tools":[{"functionDeclarations":[{"name":"fixture","parameters":{"type":"OBJECT"}}]}]}),
    ];
    for request in requests {
        let original = request.clone();
        let size = RequestContextSize::capture(&request);
        assert_eq!(
            size,
            RequestContextSize::capture_with_catalog_bytes(
                &request,
                crate::tool_policy::catalog_stats(&request).bytes,
            )
        );
        assert_eq!(
            size.body_bytes,
            serde_json::to_vec(&request).unwrap().len() as u64
        );
        assert!(size.instruction_bytes > 0);
        assert!(size.conversation_bytes > 0);
        assert!(size.tool_catalog_bytes > 0);
        assert_eq!(request, original);
        let serialized = serde_json::to_string(&size).unwrap();
        assert!(!serialized.contains("synthetic"));
        assert!(!serialized.contains("fixture"));
        assert!(!serialized.contains("hello"));
    }
}

#[test]
fn additional_tools_are_counted_only_as_catalog() {
    let rules = json!({"role":"developer","content":"synthetic policy"});
    let tools = json!([{"type":"function","name":"fixture","parameters":{"type":"object"}}]);
    for role in [Value::Null, json!("developer")] {
        let request =
            json!({"input":[rules, {"type":"additional_tools","role":role,"tools":tools}, rules]});
        let size = RequestContextSize::capture_bps_upstream(&request);
        let rule_bytes = serialized_bytes(&rules);
        assert_eq!(size.body_bytes, serialized_bytes(&request));
        assert_eq!(size.instruction_bytes, 2 * rule_bytes);
        assert_eq!(size.tool_catalog_bytes, serialized_bytes(&tools));
        assert_eq!(size.conversation_bytes, 0);
        assert_eq!(
            size.instruction_placement,
            Some(InstructionPlacement {
                leading_bytes: rule_bytes,
                trailing_bytes: rule_bytes,
            })
        );
    }
}

#[test]
fn ordinary_text_has_no_invented_instructions_or_tools() {
    let size = RequestContextSize::capture(&json!({"input":"hello"}));
    assert_eq!(size.instruction_bytes, 0);
    assert_eq!(size.tool_catalog_bytes, 0);
    assert_eq!(size.conversation_bytes, 7);
}

#[test]
fn bps_instruction_placement_counts_only_disjoint_input_edges() {
    let rules = json!({"role":"developer","content":"synthetic rules: \"🦜\"\n"});
    let system = json!({"role":"system","content":"synthetic policy"});
    let bytes = |value: &Value| serde_json::to_vec(value).unwrap().len() as u64;
    let (d, s) = (bytes(&rules), bytes(&system));
    let request = json!({"input":[rules, system, {"type":"reasoning"}, rules,
        {"type":"function_call_output","output":"synthetic result"}, rules, system]});
    let measured = RequestContextSize::capture_bps_upstream(&request);
    assert_eq!(measured.instruction_bytes, 3 * d + 2 * s);
    assert_eq!(measured.body_bytes, bytes(&request));
    let split = measured.instruction_placement.unwrap();
    assert_eq!((split.leading_bytes, split.trailing_bytes), (d + s, d + s));
    let encoded = serde_json::to_value(measured).unwrap();
    assert_eq!(
        encoded["instructionPlacement"],
        json!({"leadingBytes":d+s,"trailingBytes":d+s})
    );
    assert!(!encoded.to_string().contains("synthetic"));
    assert!(
        RequestContextSize::capture(&request)
            .instruction_placement
            .is_none()
    );

    for (items, expected) in [
        (json!([]), (0, 0)),
        (json!([{"role":"user","content":"hi"}]), (0, 0)),
        (json!([rules, system]), (d + s, 0)),
        (json!([{"type":"function_call"}, rules]), (0, d)),
    ] {
        let size = RequestContextSize::capture_bps_upstream(&json!({"input":items}));
        let split = size.instruction_placement.unwrap();
        assert_eq!((split.leading_bytes, split.trailing_bytes), expected);
    }
    for request in [json!({}), json!({"input":null}), json!({"input":"text"})] {
        assert!(
            RequestContextSize::capture_bps_upstream(&request)
                .instruction_placement
                .is_none()
        );
    }
}

#[test]
fn size_matches_json_for_empty_null_escaped_and_large_inputs() {
    let requests = [
        json!(null),
        json!(["not an object", 123]),
        json!({}),
        json!({"input":[],"messages":null,"instructions":null,"tools":[]}),
        json!({"input":"Привет\n\"🦜\"","odd\"key\\":true,"model":"test"}),
        json!({"input":[{"role":"developer","content":"rules"},{"role":"user","content":"hi"},null],"system":"system","max_output_tokens":1024}),
        json!({"system_instruction":{"parts":[{"text":"rules"}]},"contents":[{"role":"model","parts":[{"text":"answer"}]}]}),
        json!({"messages":[{"role":"user","content":[{"type":"image","source":{"data":"a".repeat(1024 * 1024)}}]}]}),
    ];
    for request in requests {
        assert_eq!(
            RequestContextSize::capture(&request).body_bytes,
            serde_json::to_vec(&request).unwrap().len() as u64
        );
    }
}

#[test]
fn category_sizes_preserve_null_items_and_omit_array_delimiters() {
    let instruction = json!({"role":"developer","content":"rules"});
    let message = json!({"role":"user","content":"hi"});
    let tools = json!([{"type":"function","name":"fixture"}]);
    let request = json!({
        "instructions":null,
        "system":"system",
        "input":[instruction,message,null,{"type":"additional_tools","tools":tools}],
        "contents":[],
    });
    let bytes = serialized_bytes;
    let size = RequestContextSize::capture(&request);
    assert_eq!(
        size.instruction_bytes,
        bytes(&instruction) + bytes(&json!("system"))
    );
    assert_eq!(
        size.conversation_bytes,
        bytes(&message) + bytes(&Value::Null)
    );
    assert_eq!(size.tool_catalog_bytes, bytes(&tools));
}

#[test]
#[ignore = "local context-size benchmark; no provider requests"]
fn large_context_capture_latency() {
    let message = json!({"role":"user","content":"synthetic text\n".repeat(8192)});
    let request = json!({"model":"fixture","input":vec![message; 10],"tools":[]});
    let expected_bytes = serde_json::to_vec(&request).unwrap().len() as u64;
    let started = std::time::Instant::now();
    for _ in 0..100 {
        let sizes = std::hint::black_box(RequestContextSize::capture(&request));
        assert_eq!(sizes.body_bytes, expected_bytes);
    }
    eprintln!(
        "capture 100 x {expected_bytes} bytes: {:?}",
        started.elapsed()
    );
}
