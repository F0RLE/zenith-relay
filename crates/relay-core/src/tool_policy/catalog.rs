use super::CatalogStats;
use crate::json_size::serialized_bytes;
use serde_json::Value;

const MAX_NAMESPACE_DEPTH: usize = 16;

fn tools_declare_web_search(container: &Value) -> bool {
    container
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                matches!(
                    tool.get("type").and_then(Value::as_str),
                    Some(
                        "web_search"
                            | "web_search_2025_08_26"
                            | "web_search_preview"
                            | "web_search_preview_2025_03_11"
                    )
                )
            })
        })
}

fn input_declares_web_search(request: &Value) -> bool {
    let declares_in_input = |item: &Value| {
        matches!(
            item.get("type").and_then(Value::as_str),
            Some("additional_tools" | "tool_search_output")
        ) && tools_declare_web_search(item)
    };
    match request.get("input") {
        Some(Value::Array(items)) => items.iter().any(declares_in_input),
        Some(item) => declares_in_input(item),
        None => false,
    }
}

/// Declarations present in this Responses payload, not calls or an inherited catalog.
pub(crate) fn responses_web_search_declared(request: &Value) -> bool {
    tools_declare_web_search(request) || input_declares_web_search(request)
}

/// For socket selection, an explicit current catalog takes precedence over history.
pub(crate) fn responses_web_search_enabled(request: &Value) -> bool {
    if request.get("tools").is_none_or(Value::is_null) {
        input_declares_web_search(request)
    } else {
        tools_declare_web_search(request)
    }
}

fn arrays(request_payload: &Value, visit_array: &mut impl FnMut(&Value)) {
    for field in ["tools", "functions"] {
        if let Some(tool_array) = request_payload.get(field) {
            visit_array(tool_array);
        }
    }
    if let Some(response_object) = request_payload
        .get("response")
        .filter(|response_value| response_value.is_object())
    {
        arrays(response_object, visit_array);
    }
    if let Some(input_items) = request_payload.get("input").and_then(Value::as_array) {
        for input_item in input_items {
            if input_item.get("type").and_then(Value::as_str) == Some("additional_tools")
                && let Some(tool_array) = input_item.get("tools")
            {
                visit_array(tool_array);
            }
        }
    }
}

fn visit_entries(request_payload: &Value, visit_tool: &mut impl FnMut(&Value)) {
    arrays(request_payload, &mut |tool_array| {
        visit_array(tool_array, 0, visit_tool)
    });
}

fn visit_array(tool_array: &Value, depth: usize, visit_tool: &mut impl FnMut(&Value)) {
    let Some(tool_values) = tool_array.as_array() else {
        return;
    };
    for tool_value in tool_values {
        if depth < MAX_NAMESPACE_DEPTH
            && tool_value.get("type").and_then(Value::as_str) == Some("namespace")
            && tool_value.get("tools").is_some_and(Value::is_array)
        {
            visit_array(&tool_value["tools"], depth + 1, visit_tool);
        } else if depth < MAX_NAMESPACE_DEPTH
            && tool_value
                .get("functionDeclarations")
                .is_some_and(Value::is_array)
        {
            visit_array(&tool_value["functionDeclarations"], depth + 1, visit_tool);
            if tool_value
                .as_object()
                .is_some_and(|tool_object| tool_object.len() > 1)
            {
                visit_tool(tool_value);
            }
        } else if tool_value.is_object() {
            visit_tool(tool_value);
        }
    }
}

pub(crate) fn catalog_stats(request_payload: &Value) -> CatalogStats {
    catalog_stats_with_sizes(request_payload, true)
}

pub(crate) fn catalog_stats_with_sizes(
    request_payload: &Value,
    measure_sizes: bool,
) -> CatalogStats {
    let mut stats = CatalogStats::default();
    let mut search = false;
    let mut deferred = false;
    // `tool_search` is a provider control entry, not one of the client's
    // callable definitions. Do not report a catalog growing from N to N+1
    // just because Relay added that control entry.
    visit_entries(request_payload, &mut |tool| {
        if tool.get("type").and_then(Value::as_str) == Some("tool_search") {
            search = true;
        } else {
            stats.count = stats.count.saturating_add(1);
            deferred |= tool.get("defer_loading").and_then(Value::as_bool) == Some(true);
        }
    });
    stats.deferred_search = search && deferred;
    if !measure_sizes {
        return stats;
    }
    arrays(request_payload, &mut |tool_array| {
        if tool_array.is_array() {
            stats.bytes = stats.bytes.saturating_add(serialized_bytes(tool_array));
        }
    });
    stats
}
