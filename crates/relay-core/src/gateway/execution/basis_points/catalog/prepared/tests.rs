use super::*;
use serde_json::json;

#[test]
fn memory_diagnostics_expose_only_cache_accounting_not_declarations() {
    let tool = tool(
        "synthetic",
        None,
        "function",
        &declaration("synthetic-private-description"),
    );
    assert!(!tool.description(true).is_empty());
    let snapshot = cache_memory_diagnostics();
    assert_eq!(snapshot.key, "tool_presentations");
    assert_eq!(snapshot.basis, "allocation_estimate");
    assert_eq!(snapshot.limit_bytes, Some(MAX_RETAINED_BYTES));
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("synthetic-private-description")
    );
}

fn declaration(description: &str) -> Map<String, Value> {
    json!({"type":"function","name":"synthetic","description":description,
        "parameters":{"type":"object","properties":{"value":{"type":"integer","minimum":1}},
        "required":["value"],"additionalProperties":false}})
    .as_object()
    .unwrap()
    .clone()
}

#[test]
fn repeated_declarations_share_parsed_and_rendered_state() {
    let spec = declaration("Synthetic reuse fixture");
    let first = tool("synthetic", Some("fixture"), "function", &spec);
    let second = tool("synthetic", Some("fixture"), "function", &spec);
    assert!(Arc::ptr_eq(&first.spec, &second.spec));
    assert!(Arc::ptr_eq(&first.presentation, &second.presentation));
    assert!(std::ptr::eq(
        first.description(false),
        second.description(false)
    ));
    assert!(first.description(false).contains("\"minimum\":1"));
    assert!(
        first
            .description(true)
            .contains("\"additionalProperties\":false")
    );
}

#[test]
fn schemas_namespaces_and_current_policy_never_leak_through_reuse() {
    let spec = declaration("Synthetic isolation fixture");
    let first = tool("synthetic", Some("first"), "function", &spec);
    let second = tool("synthetic", Some("second"), "function", &spec);
    assert!(!Arc::ptr_eq(&first.spec, &second.spec));
    assert!(second.description(false).contains("second.synthetic"));
    let mut changed = spec.clone();
    changed["parameters"]["properties"]["value"]["minimum"] = json!(9);
    let changed = tool("synthetic", Some("first"), "function", &changed);
    assert!(!Arc::ptr_eq(&first.spec, &changed.spec));
    assert!(changed.description(false).contains("\"minimum\":9"));
    let request = json!({"tools":[spec],"tool_choice":"none"});
    let catalog = super::super::client_tools(&request).unwrap();
    assert!(super::super::selected_tools(&request, &catalog).is_empty());
    assert!(
        super::super::client_tools(&json!({"tools":[]}))
            .unwrap()
            .is_empty()
    );
}
