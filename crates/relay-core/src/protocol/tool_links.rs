//! Direct tool links in protocol envelopes, without walking tool payloads.

use crate::WireApi;
use serde_json::Value;

pub(crate) fn request_call_ids(request: &Value, client: WireApi) -> impl Iterator<Item = &str> {
    request_tool_ids(request, client, RequestLink::Call)
}

pub(crate) fn request_result_ids(request: &Value, client: WireApi) -> impl Iterator<Item = &str> {
    request_tool_ids(request, client, RequestLink::Result)
}

#[derive(Clone, Copy)]
enum RequestLink {
    Call,
    Result,
}

fn request_tool_ids(
    request: &Value,
    client: WireApi,
    link: RequestLink,
) -> impl Iterator<Item = &str> {
    let entries = match (client, link) {
        // An Interactions result can identify an owner, but its call cannot
        // make native state portable.
        (WireApi::GeminiInteractions, RequestLink::Call) => &[],
        (WireApi::Responses | WireApi::GeminiInteractions, _) => array_field(request, "input"),
        (WireApi::ChatCompletions | WireApi::Messages, _) => array_field(request, "messages"),
        (WireApi::Gemini, _) => array_field(request, "contents"),
    };
    entries
        .iter()
        .flat_map(move |entry| match (client, link) {
            (WireApi::Messages, _) => array_field(entry, "content"),
            (WireApi::Gemini, _) => array_field(entry, "parts"),
            (WireApi::ChatCompletions, RequestLink::Call) => {
                if text_field(entry, "role") == Some("assistant") {
                    array_field(entry, "tool_calls")
                } else {
                    &[]
                }
            }
            _ => std::slice::from_ref(entry),
        })
        .filter_map(move |item| match link {
            RequestLink::Call => call_id(item, client, true),
            RequestLink::Result => result_id(item, client),
        })
}

pub(crate) fn response_call_ids(body: &Value, client: WireApi) -> impl Iterator<Item = &str> {
    let (entries, event_item) = match client {
        WireApi::Responses => (
            array_field(body.get("response").unwrap_or(body), "output"),
            body.get("item"),
        ),
        WireApi::GeminiInteractions => (
            super::interactions::output(super::interactions::resource(body))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice),
            body.get("step").or_else(|| body.get("content")),
        ),
        WireApi::ChatCompletions => (array_field(body, "choices"), None),
        WireApi::Messages => (array_field(body, "content"), body.get("content_block")),
        WireApi::Gemini => (array_field(body, "candidates"), None),
    };
    entries
        .iter()
        .chain(event_item)
        .flat_map(move |entry| match client {
            WireApi::ChatCompletions => entry
                .get("message")
                .or_else(|| entry.get("delta"))
                .map_or(&[][..], |message| array_field(message, "tool_calls")),
            WireApi::Gemini => entry
                .get("content")
                .map_or(&[][..], |content| array_field(content, "parts")),
            _ => std::slice::from_ref(entry),
        })
        .filter_map(move |item| call_id(item, client, false))
}

pub(crate) fn responses_output_call_ids(response: &Value) -> impl Iterator<Item = &str> {
    array_field(response, "output")
        .iter()
        .filter_map(|item| call_id(item, WireApi::Responses, false))
}

fn call_id(item: &Value, client: WireApi, legacy_item_fallback: bool) -> Option<&str> {
    let field = match client {
        WireApi::Responses
            if matches!(
                text_field(item, "type"),
                Some("function_call" | "custom_tool_call")
            ) =>
        {
            // Legacy request history falls back only when call_id is absent.
            // Exact output links require call_id.
            match item.get("call_id") {
                None if legacy_item_fallback => item.get("id"),
                value => value,
            }
        }
        WireApi::ChatCompletions => item.get("id"),
        WireApi::Messages if text_field(item, "type") == Some("tool_use") => item.get("id"),
        WireApi::Gemini => item.pointer("/functionCall/id"),
        WireApi::GeminiInteractions if text_field(item, "type") == Some("function_call") => {
            item.get("id")
        }
        _ => None,
    };
    field.and_then(Value::as_str)
}

fn result_id(item: &Value, client: WireApi) -> Option<&str> {
    let field = match client {
        WireApi::Responses
            if matches!(
                text_field(item, "type"),
                Some("function_call_output" | "custom_tool_call_output")
            ) =>
        {
            item.get("call_id")
        }
        WireApi::ChatCompletions if text_field(item, "role") == Some("tool") => {
            item.get("tool_call_id")
        }
        WireApi::Messages if text_field(item, "type") == Some("tool_result") => {
            item.get("tool_use_id")
        }
        WireApi::Gemini => item.pointer("/functionResponse/id"),
        WireApi::GeminiInteractions if text_field(item, "type") == Some("function_result") => {
            item.get("call_id")
        }
        _ => None,
    };
    field.and_then(Value::as_str)
}

fn array_field<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value
        .get(field)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn text_field<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn responses_uses_item_ids_only_for_legacy_request_history() {
        let items = json!([
            {"type":"function_call","id":"fc_item","call_id":"call_explicit"},
            {"type":"custom_tool_call","id":"call_legacy"},
            {"type":"function_call","id":"fc_null","call_id":null},
            {"type":"function_call_output","call_id":"call_explicit","output":[
                {"type":"function_call","call_id":"call_nested"}
            ]}
        ]);
        let request = json!({"input": items});
        assert_eq!(
            request_call_ids(&request, WireApi::Responses).collect::<Vec<_>>(),
            ["call_explicit", "call_legacy"]
        );
        assert_eq!(
            request_result_ids(&request, WireApi::Responses).collect::<Vec<_>>(),
            ["call_explicit"]
        );
        let response = json!({"output": request["input"]});
        assert_eq!(
            responses_output_call_ids(&response).collect::<Vec<_>>(),
            ["call_explicit"]
        );
    }
}
