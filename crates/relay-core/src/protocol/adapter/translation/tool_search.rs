use super::*;
use crate::protocol::adapter::contracts::ResponsesInput;
use serde_json::json;

pub(super) fn history_block(item: &Value) -> AdapterResult<Block> {
    checked(
        item,
        &[
            "type",
            "id",
            "execution",
            "call_id",
            "status",
            "arguments",
            "tools",
        ],
    )?;
    if item
        .get("status")
        .is_some_and(|status| !status.is_null() && status.as_str() != Some("completed"))
    {
        return Err(AdapterError::invalid_request().with_parameter("tool_search.status"));
    }
    let id = required_text(item, "call_id")?.into();
    if item["type"] == "tool_search_call" {
        checked(
            item,
            &["type", "id", "execution", "call_id", "status", "arguments"],
        )?;
        let arguments = item
            .get("arguments")
            .filter(|value| value.is_object())
            .ok_or_else(AdapterError::invalid_request)?;
        let target = ClientToolTarget::from_call(
            item.as_object().ok_or_else(AdapterError::invalid_request)?,
        )?;
        Ok(Block::ToolCall {
            id,
            name: target.upstream_name(),
            arguments: arguments.to_string(),
        })
    } else {
        checked(
            item,
            &["type", "id", "execution", "call_id", "status", "tools"],
        )?;
        let tools = item
            .get("tools")
            .filter(|value| value.is_array())
            .ok_or_else(AdapterError::invalid_request)?;
        Ok(Block::ToolResult {
            id,
            name: String::new(),
            content: vec![Block::Text(json!({"tools":tools}).to_string())],
            is_error: false,
            format: ToolResultFormat::JsonObject,
        })
    }
}

fn names(
    tools: &[Value],
    namespace: Option<&str>,
    deferred: bool,
    found: &mut BTreeSet<String>,
) -> AdapterResult<()> {
    for tool in tools {
        if tool["type"] == "namespace" {
            let name = required_text(tool, "name")?;
            let namespace =
                namespace.map_or_else(|| name.to_owned(), |parent| format!("{parent}.{name}"));
            names(
                tool.get("tools")
                    .and_then(Value::as_array)
                    .ok_or_else(AdapterError::unsupported_tool)?,
                Some(&namespace),
                deferred,
                found,
            )?;
        } else if tool["type"] != "tool_search"
            && (!deferred || optional_bool(tool, "defer_loading")? == Some(true))
        {
            let target = ClientToolTarget::from_definition(
                tool.as_object()
                    .ok_or_else(AdapterError::unsupported_tool)?,
                namespace,
            )?;
            found.insert(target.upstream_name());
        }
    }
    Ok(())
}

pub(super) fn filter_deferred(
    request: &mut Request,
    input: ResponsesInput<'_>,
    catalog: &[Value],
) -> AdapterResult<()> {
    if !request
        .client_tools
        .values()
        .any(|target| target.kind == ResponsesToolKind::ToolSearch)
        && !input
            .items()
            .any(|item| item["type"] == "tool_search_call" && item["execution"] == "client")
    {
        return Ok(());
    }
    let mut deferred = BTreeSet::new();
    names(catalog, None, true, &mut deferred)?;
    let mut loaded = BTreeSet::new();
    for item in input.items() {
        if matches!(
            item["type"].as_str(),
            Some("tool_search_output" | "additional_tools")
        ) {
            names(
                item.get("tools")
                    .and_then(Value::as_array)
                    .ok_or_else(AdapterError::invalid_request)?,
                None,
                false,
                &mut loaded,
            )?;
        }
    }
    if let Some(ToolChoice::Function(name)) = &request.tool_choice {
        loaded.insert(name.clone());
    }
    request
        .tools
        .retain(|tool| !deferred.contains(&tool.name) || loaded.contains(&tool.name));
    deferred.retain(|name| loaded.contains(name));
    request.deferred_responses = deferred;
    Ok(())
}

pub(super) fn lower_result(
    block: &mut Block,
    targets: &BTreeMap<String, ClientToolTarget>,
    references: Option<&mut MessagesReferences>,
) -> AdapterResult<()> {
    let Block::ToolResult {
        id,
        name,
        content,
        format,
        ..
    } = block
    else {
        return Ok(());
    };
    if !targets
        .get(name)
        .is_some_and(|target| target.kind == ResponsesToolKind::ToolSearch)
    {
        return Ok(());
    }
    let [Block::Text(text)] = content.as_slice() else {
        return Err(AdapterError::invalid_request());
    };
    let payload: Value = serde_json::from_str(text).map_err(|_| AdapterError::invalid_request())?;
    let mut loaded = BTreeSet::new();
    names(
        payload
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(AdapterError::invalid_request)?,
        None,
        false,
        &mut loaded,
    )?;
    // Exact definitions stay in the catalog and checkpoint, not twice in the model input.
    *content = vec![Block::Text(json!({"loaded_tools":loaded}).to_string())];
    *format = ToolResultFormat::JsonObject;
    if let Some(references) = references {
        references.results.insert(id.clone(), loaded);
    }
    Ok(())
}

/// Only validated client-search call IDs enter this map. Never interpret an
/// ordinary tool's text as a declaration or grant authority from old history.
#[derive(Default)]
pub(super) struct MessagesReferences {
    results: BTreeMap<String, BTreeSet<String>>,
}

impl MessagesReferences {
    pub(super) fn for_request(
        request: &Request,
        protocol: WireApi,
        capabilities: Option<&crate::model_metadata::ModelCapabilities>,
    ) -> Option<Self> {
        (protocol == WireApi::Messages
            && request.origin == Some(WireApi::Responses)
            && capabilities.is_some_and(|c| c.messages_tool_references)
            && !request.deferred_responses.is_empty()
            && !matches!(
                request.tool_choice,
                Some(ToolChoice::None | ToolChoice::Function(_))
            )
            && request.tools.iter().any(|tool| {
                request
                    .client_tools
                    .get(&tool.name)
                    .is_some_and(|target| target.kind == ResponsesToolKind::ToolSearch)
            }))
        .then(Self::default)
    }

    pub(super) fn apply(self, fields: &mut serde_json::Map<String, Value>, request: &Request) {
        if self.results.is_empty() {
            return;
        }
        let allowed = request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .filter(|name| request.deferred_responses.contains(*name))
            .collect::<BTreeSet<_>>();
        let mut referenced = BTreeSet::new();
        let Some(messages) = fields.get_mut("messages").and_then(Value::as_array_mut) else {
            return;
        };
        for message in messages {
            let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            for block in blocks.iter_mut().filter(|b| b["type"] == "tool_result") {
                let Some(id) = block["tool_use_id"].as_str() else {
                    continue;
                };
                let Some(names) = self.results.get(id) else {
                    continue;
                };
                // Preserve the portable representation for empty, mixed or
                // revoked results. Never produce a dangling tool_reference.
                if names.is_empty() || !names.iter().all(|n| allowed.contains(n.as_str())) {
                    continue;
                }
                referenced.extend(names.iter().map(String::as_str));
                block["content"] = Value::Array(
                    names
                        .iter()
                        .map(|name| json!({"type":"tool_reference","tool_name":name}))
                        .collect(),
                );
            }
        }
        let Some(tools) = fields.get_mut("tools").and_then(Value::as_array_mut) else {
            return;
        };
        for tool in tools {
            if tool["name"]
                .as_str()
                .is_some_and(|n| referenced.contains(n))
            {
                tool["defer_loading"] = Value::Bool(true);
            }
        }
    }
}
