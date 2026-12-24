//! A complete trusted catalog with a smaller, deterministic model-facing view.
use super::catalog::{ClientTool, client_tool_call_name, selected_tools};
use super::prepare::describe_tools;
use super::schema::{PROMPT_SCHEMA_NOTATION, parameter_schema};
use crate::protocol::AdapterError;
use crate::usage::{
    BasisPointsCatalogDiagnostics, BasisPointsCatalogSelectionReason, ToolCatalogRepresentation,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const OPTION: &str = "relay_bps_tool_catalog";
pub(super) const LOOKUP_TOOL: &str = "relay.catalog";
const DISCOVERY_MIN_TOOLS: usize = 24;
const DISCOVERY_MIN_CATALOG_BYTES: u64 = 24 * 1024;
pub(super) const PRELOAD_MAX_BYTES: usize = 16 * 1024;
const EAGER_TOOL_LIMIT: usize = 8;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum CatalogMode {
    Auto,
    Full,
    Compact,
    Discovery,
}

pub(super) fn requested_mode(request: &Value) -> Result<CatalogMode, AdapterError> {
    match request.get(OPTION).and_then(Value::as_str) {
        None if request.get(OPTION).is_none() => Ok(CatalogMode::Auto),
        Some("auto") => Ok(CatalogMode::Auto),
        Some("full") => Ok(CatalogMode::Full),
        Some("compact") => Ok(CatalogMode::Compact),
        Some("discovery") => Ok(CatalogMode::Discovery),
        _ => Err(AdapterError::invalid_request().with_parameter(OPTION)),
    }
}

pub(super) fn uses_discovery(tools: &[ClientTool], request: &Value) -> bool {
    discovery_for_refs(&tools.iter().collect::<Vec<_>>(), request)
}

fn discovery_for_refs(tools: &[&ClientTool], request: &Value) -> bool {
    if tools.is_empty() || tools.iter().any(|tool| tool.matches_key(LOOKUP_TOOL)) {
        return false;
    }
    match requested_mode(request) {
        Ok(CatalogMode::Discovery) => true,
        Ok(CatalogMode::Auto) if tools.len() >= DISCOVERY_MIN_TOOLS => {
            let mut catalog_bytes = 0;
            tools.iter().any(|tool| {
                catalog_bytes += tool.serialized_spec.len() as u64;
                catalog_bytes >= DISCOVERY_MIN_CATALOG_BYTES
            })
        }
        _ => false,
    }
}

pub(super) fn loaded_names(tools: &[&ClientTool], request: &Value) -> BTreeSet<String> {
    let mut loaded = historical_names(tools, request);
    let explicit = explicit_selection(request);
    add_eager_names(tools, explicit, &mut loaded);
    loaded
}

fn historical_names(tools: &[&ClientTool], request: &Value) -> BTreeSet<String> {
    let available: BTreeSet<_> = tools.iter().map(|tool| tool.key()).collect();
    request
        .get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| {
            matches!(
                item["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            )
        })
        .filter_map(|item| item.as_object())
        .map(client_tool_call_name)
        .filter(|name| available.contains(name))
        .collect()
}

fn explicit_selection(request: &Value) -> bool {
    request["tool_choice"]["type"]
        .as_str()
        .is_some_and(|kind| matches!(kind, "function" | "custom" | "allowed_tools"))
}

fn add_eager_names(tools: &[&ClientTool], explicit: bool, loaded: &mut BTreeSet<String>) {
    let mut eager_bytes = 0;
    let mut eager_count = 0;
    let mut ordered = tools
        .iter()
        .copied()
        .filter(|tool| {
            let deferred = tool.spec.get("defer_loading").and_then(Value::as_bool);
            deferred != Some(true) && (deferred == Some(false) || is_core_tool(tool) || explicit)
        })
        .collect::<Vec<_>>();
    // The core tools must not lose their eager slots to alphabetically earlier
    // optional declarations. Deferral was filtered before sorting; budgets remain.
    ordered.sort_by_cached_key(|tool| (!is_core_tool(tool), tool.key()));
    for tool in ordered {
        if eager_count == EAGER_TOOL_LIMIT {
            break;
        }
        let name = tool.key();
        if loaded.contains(&name) {
            continue;
        }
        // A single-tool description needs no joined copy just to count bytes.
        let bytes = tool.description(false).len();
        if eager_bytes + bytes <= PRELOAD_MAX_BYTES {
            loaded.insert(name);
            eager_bytes += bytes;
            eager_count += 1;
        }
    }
}

fn is_core_tool(tool: &ClientTool) -> bool {
    tool.namespace.is_none()
        && matches!(
            tool.name.as_str(),
            "exec_command" | "apply_patch" | "write_stdin"
        )
}

pub(super) fn describe_catalog(tools: &[&ClientTool], request: &Value) -> String {
    if !discovery_for_refs(tools, request) {
        return describe_tools(tools, requested_mode(request) == Ok(CatalogMode::Full));
    }
    let mut text = format!(
        "Relay-local catalog discovery (not provider-hosted tool search). All indexed tools remain available. \
         Index JSON groups tools as {{kind:{{namespace:[names]}}}}. An empty namespace means each name is complete; \
         otherwise the exact callable name is namespace + '.' + name. These are not aliases. \
         Descriptions, usage rules, and argument schemas are loaded on demand. \
         Permitted tools in Loaded tool contracts do not need another lookup. \
         Before using any other tool whose full contract is not loaded in this conversation, load it \
         through native run_officejs with references=[\"{LOOKUP_TOOL}\"] and code containing JSON \
         {{\"names\":[\"exact.qualified.name\"]}} (up to 8 names), or {{\"query\":\"keywords\",\"limit\":5}}. \
         Collect independent missing contracts into one names lookup instead of one lookup per tool; do not speculate about tools the current step does not need. \
         Query searches original names, descriptions, and schema text; use catalog-language keywords when names are unclear. \
         Lookup reused entries name a contract already present: source=loaded_tool_contracts points to Loaded tool contracts; call_id points to an earlier lookup result. Use that definition without another lookup. \
         This read-only lookup runs inside Relay, never in the client or Excel, and does not satisfy required client tool choice. \
         After lookup, call the real client tool using its original identity. No lookup is needed for a text-only answer. \
         Catalog lookups may share a response with client calls; Relay consumes only the local lookups. Tool index:\n"
    );
    text.push_str(&catalog_index(tools));
    text
}

pub(super) fn catalog_index(tools: &[&ClientTool]) -> String {
    let mut index: BTreeMap<&str, BTreeMap<&str, Vec<&str>>> = BTreeMap::new();
    for tool in tools {
        index
            .entry(tool.kind.as_str())
            .or_default()
            .entry(tool.namespace.as_deref().unwrap_or_default())
            .or_default()
            .push(tool.name.as_str());
    }
    for namespaces in index.values_mut() {
        for names in namespaces.values_mut() {
            names.sort_unstable();
        }
    }
    serde_json::json!(index).to_string()
}

/// Root-only declarations can expose a bounded, stable subset alongside the
/// index. Explicit declaration timelines must not move definitions forward.
pub(super) fn root_preload_names(
    tools: &[ClientTool],
    request: &Value,
) -> Option<BTreeSet<String>> {
    let input = &request["input"];
    let items = input
        .as_array()
        .map_or(std::slice::from_ref(input), Vec::as_slice);
    if items.iter().any(|item| {
        matches!(
            item["type"].as_str(),
            Some("additional_tools" | "tool_search_output")
        )
    }) || !uses_discovery(tools, request)
    {
        return None;
    }
    let mut names = BTreeSet::new();
    add_eager_names(&tools.iter().collect::<Vec<_>>(), false, &mut names);
    Some(names)
}

pub(super) fn permitted_loaded_names(
    callable: &[ClientTool],
    request: &Value,
    root_preloads: Option<&BTreeSet<String>>,
) -> BTreeSet<String> {
    let tools = callable.iter().collect::<Vec<_>>();
    let mut loaded = loaded_names(&tools, request);
    let Some(root_preloads) = root_preloads else {
        return loaded;
    };
    loaded.extend(
        tools
            .iter()
            .map(|tool| tool.key())
            .filter(|name| root_preloads.contains(name)),
    );
    loaded
}

pub(super) fn loaded_contracts(
    catalog: &[ClientTool],
    callable: &[ClientTool],
    request: &Value,
) -> Option<String> {
    if !uses_discovery(catalog, request) {
        return None;
    }
    let root_preloads = root_preload_names(catalog, request);
    let loaded = permitted_loaded_names(callable, request, root_preloads.as_ref());
    describe_named_contracts(callable, &loaded, root_preloads.as_ref())
}

pub(super) fn describe_named_contracts(
    tools: &[ClientTool],
    names: &BTreeSet<String>,
    already_visible: Option<&BTreeSet<String>>,
) -> Option<String> {
    let mut ordered = tools
        .iter()
        .filter(|tool| {
            let name = tool.key();
            names.contains(&name) && already_visible.is_none_or(|names| !names.contains(&name))
        })
        .collect::<Vec<_>>();
    ordered.sort_by_cached_key(|tool| tool.key());
    describe_loaded_contracts(&ordered)
}

pub(super) fn describe_loaded_contracts(known: &[&ClientTool]) -> Option<String> {
    (!known.is_empty()).then(|| {
        let notation = if known.iter().any(|tool| parameter_schema(tool).is_some()) {
            PROMPT_SCHEMA_NOTATION
        } else {
            ""
        };
        format!(
            "{notation}Loaded tool contracts (subject to current tool choice; no catalog lookup needed):\n{}",
            describe_tools(known, false)
        )
    })
}

pub(super) fn loaded_schema_bytes(tools: &[ClientTool], loaded: &BTreeSet<String>) -> u64 {
    visible_schema_bytes(tools, loaded, None)
}

pub(super) fn visible_schema_bytes(
    tools: &[ClientTool],
    loaded: &BTreeSet<String>,
    root_preloads: Option<&BTreeSet<String>>,
) -> u64 {
    tools
        .iter()
        .filter(|tool| {
            let name = tool.key();
            loaded.contains(&name) || root_preloads.is_some_and(|names| names.contains(&name))
        })
        .map(|tool| tool.schema_bytes(false))
        .sum()
}

pub(super) fn diagnostics(tools: &[ClientTool], request: &Value) -> BasisPointsCatalogDiagnostics {
    let mut ordered = tools.iter().collect::<Vec<_>>();
    ordered.sort_by_cached_key(|tool| tool.key());
    let discovery = uses_discovery(tools, request);
    let full = requested_mode(request) == Ok(CatalogMode::Full);
    let callable = selected_tools(request, tools);
    let root_preloads = root_preload_names(tools, request);
    let loaded = permitted_loaded_names(&callable, request, root_preloads.as_ref());
    BasisPointsCatalogDiagnostics {
        mode: if discovery {
            "discovery"
        } else if full {
            "full"
        } else {
            "compact"
        }
        .to_string(),
        representation: Some(ToolCatalogRepresentation::PromptTextNotNativeToolsArray),
        selection_reason: selection_reason(tools, request, discovery),
        full_schema_bytes: tools.iter().map(|tool| tool.schema_bytes(true)).sum(),
        rendered_schema_bytes: if discovery {
            visible_schema_bytes(tools, &loaded, root_preloads.as_ref())
        } else {
            tools.iter().map(|tool| tool.schema_bytes(full)).sum()
        },
        catalog_prompt_bytes: describe_catalog(&ordered, request).len() as u64,
        loaded_tool_count: if discovery { loaded.len() } else { tools.len() }.min(u16::MAX as usize)
            as u16,
        ..Default::default()
    }
}

fn selection_reason(
    tools: &[ClientTool],
    request: &Value,
    discovery: bool,
) -> Option<BasisPointsCatalogSelectionReason> {
    use BasisPointsCatalogSelectionReason as Reason;
    let mode = requested_mode(request).ok()?;
    Some(match mode {
        CatalogMode::Full => Reason::RequestedFull,
        CatalogMode::Compact => Reason::RequestedCompact,
        _ if tools.is_empty() => Reason::NoTools,
        _ if tools.iter().any(|tool| tool.matches_key(LOOKUP_TOOL)) => Reason::LookupToolPresent,
        CatalogMode::Discovery => Reason::RequestedDiscovery,
        CatalogMode::Auto if discovery => Reason::AutomaticDiscovery,
        CatalogMode::Auto => Reason::BelowDiscoveryThreshold,
    })
}

#[cfg(test)]
mod tests;
