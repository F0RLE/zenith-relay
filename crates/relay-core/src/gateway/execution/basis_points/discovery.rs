//! Bounded, request-owned catalog lookup. Never executes a client tool.
use super::catalog::{ClientTool, client_tools, selected_tools};
use super::presentation::{
    LOOKUP_TOOL, diagnostics, loaded_names, loaded_schema_bytes, uses_discovery,
};
use super::response::{invalid_tool_output, parse_transport_envelope, validate_tool_completion};
use crate::json_size::serialized_bytes;
use crate::protocol::AdapterError;
use crate::runtime::siwc_socket::{CatalogReplay, NativeCatalog};
use crate::usage::{CatalogLookupIssue, RequestContextSize, ToolUseDiagnostics};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::gateway) mod execution;
pub(in crate::gateway) mod native;
pub(in crate::gateway::execution) use execution::{DiscoveryExecution, resolve};

const MAX_LOOKUP_ROUNDS: u8 = 8;
const MAX_LOOKUP_TOOLS: usize = 8;
const MAX_CONTINUATION_BYTES: usize = 4 * 1024 * 1024;
pub(in crate::gateway) const MAX_DISCOVERY_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

fn local_lookup_envelope(item: &Value) -> Option<Map<String, Value>> {
    let fields = item.as_object()?;
    if !fields
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(super::is_transport_tool)
    {
        return None;
    }
    // Explicit references decide routing; code remains opaque here. Missing
    // or uncertain metadata keeps legacy parsing, and actual lookups still
    // pass the full decoder. Client calls retain their terminal validation.
    if let Ok(Some(references)) = super::codec::transport_references(fields.get("arguments"))
        && !references.as_array().is_some_and(|references| {
            references.len() == 1 && references[0].as_str() == Some(LOOKUP_TOOL)
        })
    {
        return None;
    }
    parse_transport_envelope(fields)
        .ok()
        .map(|(envelope, _)| envelope)
        .filter(|envelope| envelope.get("tool").and_then(Value::as_str) == Some(LOOKUP_TOOL))
}

pub(in crate::gateway::execution) fn capture(request: &Value, tool_use: &mut ToolUseDiagnostics) {
    if tool_use.client_context.is_none() {
        return;
    }
    if let Ok(tools) = client_tools(request) {
        capture_catalog(&tools, request, tool_use);
    }
}

fn capture_catalog(tools: &[ClientTool], request: &Value, tool_use: &mut ToolUseDiagnostics) {
    if tool_use.client_context.is_some() {
        tool_use.basis_points_catalog = Some(diagnostics(tools, request));
        tool_use.deferred_tool_search = false;
    }
}

pub(in crate::gateway::execution) fn capture_prepared_context(
    original: &Value,
    upstream: &Value,
    tool_use: &mut ToolUseDiagnostics,
) {
    capture_bps_context(upstream, tool_use);
    if let Some(catalog) = tool_use.basis_points_catalog.as_mut() {
        catalog.relay_tool_instruction_bytes =
            super::prepare::prepared_tool_instructions(original, upstream)
                .map(|text| serialized_bytes(&text));
    }
}

fn capture_bps_context(upstream: &Value, tool_use: &mut ToolUseDiagnostics) {
    if tool_use.client_context.is_some() {
        tool_use.upstream_context = Some(RequestContextSize::capture_bps_upstream(upstream));
    }
}

pub(in crate::gateway) struct DiscoverySession {
    model: String,
    tools: Vec<ClientTool>,
    loaded: BTreeSet<String>,
    rendered_schema_bytes: Option<u64>,
    lookup_contracts: BTreeMap<String, String>,
    call_ids: BTreeSet<String>,
    rounds: u8,
    continuation_bytes: usize,
    prior_messages: Vec<Value>,
    prompt_prefix: Option<([u8; 32], String)>,
    preload_checkpoint: Option<[u8; 32]>,
    native: Option<native::NativeSettings>,
}

impl DiscoverySession {
    #[cfg(test)]
    pub(in crate::gateway::execution) fn new(
        request: &Value,
        diagnostics_enabled: bool,
    ) -> Result<Option<Self>, AdapterError> {
        let tools = client_tools(request)?;
        Self::from_catalog(request, tools, diagnostics_enabled)
    }

    fn prepare(
        request: &Value,
        tool_use: &mut ToolUseDiagnostics,
        mut catalog: super::catalog::RequestCatalog,
    ) -> Result<Option<Self>, AdapterError> {
        let tools = catalog.tools(request)?.to_vec();
        capture_catalog(&tools, request, tool_use);
        Self::from_catalog(request, tools, tool_use.client_context.is_some())
    }

    fn from_catalog(
        request: &Value,
        tools: Vec<ClientTool>,
        diagnostics_enabled: bool,
    ) -> Result<Option<Self>, AdapterError> {
        if !uses_discovery(&tools, request) {
            return Ok(None);
        }
        // Catalog presentation is stable across turn-local restrictions. Keep
        // lookup/preload authority restricted without switching presentation
        // modes merely because the current turn permits fewer tools.
        let root_preloads = super::presentation::root_preload_names(&tools, request);
        let permitted = selected_tools(request, &tools);
        if permitted.is_empty() {
            return Ok(None);
        }
        let loaded = super::presentation::permitted_loaded_names(
            &permitted,
            request,
            root_preloads.as_ref(),
        );
        let rendered_schema_bytes = diagnostics_enabled.then(|| {
            super::presentation::visible_schema_bytes(&tools, &loaded, root_preloads.as_ref())
        });
        let call_ids = super::history::replay_call_ids(request)
            .map(|id| id.into_owned())
            .collect();
        Ok(Some(Self {
            model: request["model"].as_str().unwrap_or_default().to_string(),
            tools: permitted,
            loaded,
            rendered_schema_bytes,
            lookup_contracts: BTreeMap::new(),
            call_ids,
            rounds: 0,
            continuation_bytes: 0,
            prior_messages: Vec::new(),
            prompt_prefix: None,
            preload_checkpoint: None,
            native: None,
        }))
    }

    fn preload(
        &mut self,
        names: &BTreeSet<String>,
        upstream: &mut Value,
    ) -> Result<(), AdapterError> {
        let mut tools: Vec<_> = self
            .tools
            .iter()
            .filter(|tool| names.contains(&tool.key()) && !self.loaded.contains(&tool.key()))
            .collect();
        tools.sort_by_cached_key(|tool| tool.key());
        let mut bytes = 0;
        tools.retain(|tool| {
            let size = super::prepare::describe_tools(&[tool], false).len();
            if bytes + size > super::presentation::PRELOAD_MAX_BYTES {
                return false;
            }
            bytes += size;
            true
        });
        if let Some(contracts) = super::presentation::describe_loaded_contracts(&tools) {
            upstream
                .get_mut("input")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| invalid_tool_output("input"))?
                .push(super::codec::text_message(
                    "developer",
                    "input_text",
                    contracts,
                ));
            self.loaded.extend(tools.iter().map(|tool| tool.key()));
            if let Some(bytes) = self.rendered_schema_bytes.as_mut() {
                *bytes += tools
                    .iter()
                    .map(|tool| tool.schema_bytes(false))
                    .sum::<u64>();
            }
        }
        Ok(())
    }

    pub(in crate::gateway) fn remember(
        &self,
        runtime: &crate::GatewayRuntime,
        local_key_id: &str,
        response: &Value,
    ) {
        if self.is_native() {
            return;
        }
        runtime.basis_points_catalog().remember(
            local_key_id,
            &self.model,
            response,
            &self.loaded,
            self.prompt_prefix
                .as_ref()
                .map(|(scope, text)| (scope, text.as_str())),
            crate::gateway::now_ms(),
        );
    }

    pub(in crate::gateway) fn advance(
        &mut self,
        response: &Value,
        upstream: &mut Value,
    ) -> Result<bool, AdapterError> {
        if self.is_native() {
            return native::advance(self, response, upstream);
        }
        let Some(items) = response.get("output").and_then(Value::as_array) else {
            return Err(invalid_tool_output("response.output"));
        };
        // Truncated calls are not executable. Let the terminal translator keep
        // the incomplete status, visible text, and actual usage; partial call
        // IDs or argument fragments must not replace that outcome with an error.
        if response["status"] == "incomplete" {
            return Ok(false);
        }
        let mut lookups = Vec::new();
        let mut client_calls = 0;
        let mut response_call_ids = BTreeSet::new();
        for item in items.iter().filter(|item| {
            matches!(
                item["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            )
        }) {
            validate_tool_completion(item)?;
            let call_id = item["call_id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| invalid_tool_output("output.relay.catalog.call_id"))?;
            let replay_id = super::history::replay_call_id(call_id);
            if self.call_ids.contains(replay_id.as_ref()) || !response_call_ids.insert(replay_id) {
                return Err(invalid_tool_output("output.relay.catalog.call_id"));
            }
            if let Some(envelope) = local_lookup_envelope(item) {
                lookups.push((item, envelope));
            } else {
                client_calls += 1;
            }
        }
        if lookups.is_empty() {
            return Ok(false);
        }
        if response["status"] != "completed" {
            return Err(invalid_tool_output("output.relay.catalog.incomplete"));
        }
        if (client_calls == 0 && self.rounds >= MAX_LOOKUP_ROUNDS)
            || lookups.len() > MAX_LOOKUP_TOOLS
        {
            return Err(invalid_tool_output("output.relay.catalog.limit"));
        }
        let mut outputs = Vec::new();
        let mut call_ids = Vec::with_capacity(lookups.len());
        let mut lookup_contracts = BTreeMap::new();
        let mut rendered_schema_bytes = self.rendered_schema_bytes;
        for (item, envelope) in lookups {
            // Stage only this round's changes. A late invalid item, byte limit,
            // or request error must not partially advance the session.
            let call_id = item["call_id"].as_str().unwrap();
            let item_id = item["id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| invalid_tool_output("output.relay.catalog.call_id"))?;
            call_ids.push(super::history::replay_call_id(call_id).into_owned());
            if client_calls != 0 {
                // These results will not be rendered or sent to another
                // generation. Preserve native identity validation, but do not
                // resolve an unused query or mark unseen contracts as loaded.
                continue;
            }
            let arguments = envelope
                .get("args")
                .and_then(|arguments| super::codec::function_arguments(arguments).ok());
            let selected = arguments
                .as_ref()
                .and_then(|arguments| lookup(&self.tools, arguments).ok());
            let selected = match selected {
                Some(selected) => selected,
                None => {
                    // A recognized local read has no side effects. Return its
                    // validation failure as a tool result so the model can
                    // correct the lookup within this turn's existing budget.
                    // Never repair or regenerate executable client calls.
                    outputs.push(json!({
                        "type":"function_call_output", "call_id":call_id, "id":item_id,
                        "output": json!({
                            "error":"invalid_catalog_lookup",
                            "message":"Use {\"names\":[\"exact.qualified.name\"]} for 1-8 indexed tools, or {\"query\":\"keywords\",\"limit\":5} with a limit from 1 to 8. Do not combine these forms. Function code must contain a JSON object, not another transport envelope.",
                            "remainingLookups":MAX_LOOKUP_ROUNDS.saturating_sub(self.rounds + 1)
                        }).to_string()
                    }));
                    continue;
                }
            };
            let mut contracts = Vec::new();
            let mut reused = Vec::new();
            for tool in selected {
                let name = tool.key();
                if let Some(prior_call) = self
                    .lookup_contracts
                    .get(&name)
                    .or_else(|| lookup_contracts.get(&name))
                {
                    reused.push(json!({"name":name,"call_id":prior_call}));
                    continue;
                }
                if self.loaded.contains(&name) {
                    // These permitted contracts are already visible.
                    // Reuse that visible source, not a fabricated lookup call ID.
                    reused.push(json!({"name":name,"source":"loaded_tool_contracts"}));
                    continue;
                }
                lookup_contracts.insert(name.clone(), call_id.to_string());
                if let Some(bytes) = rendered_schema_bytes.as_mut() {
                    *bytes += super::schema::parameter_schema(tool)
                        .map(serialized_bytes)
                        .unwrap_or(0);
                }
                let mut contract = Value::Object((*tool.spec).clone());
                contract["name"] = json!(name);
                contracts.push(contract);
            }
            let cached = contracts.is_empty() && !reused.is_empty();
            outputs.push(json!({
                "type":"function_call_output", "call_id":call_id, "id":item_id,
                "output": json!({"tools":contracts,"reused":reused,"cached":cached,"remainingLookups":MAX_LOOKUP_ROUNDS.saturating_sub(self.rounds + 1)}).to_string()
            }));
        }
        if client_calls != 0 {
            // Schema lookups are local, side-effect-free reads. Consume them
            // without another generation: the existing client calls must be
            // validated and returned, never replayed before their results.
            self.call_ids.extend(call_ids);
            return Ok(false);
        }
        let mut continuation = Value::Array(items.clone());
        continuation.as_array_mut().unwrap().extend(outputs);
        // Bound only the state introduced by local discovery. The original
        // request already passed admission; charging it again made every
        // lookup in a large, valid conversation fail before continuation.
        // Account for the assembled allocation directly, without a second
        // deep copy solely for inspecting its retained size.
        let continuation_bytes = self.continuation_bytes.saturating_add(
            crate::gateway::request_body::retained_request_bytes(&continuation),
        );
        if continuation_bytes > MAX_CONTINUATION_BYTES {
            return Err(invalid_tool_output("output.relay.catalog.bytes"));
        }
        if !upstream.get("input").is_some_and(Value::is_array) {
            return Err(invalid_tool_output("input"));
        }
        let next_iteration = upstream
            .get("metadata")
            .and_then(Value::as_object)
            .map(|metadata| {
                metadata
                    .get("agent_iteration")
                    .and_then(Value::as_str)
                    .and_then(|v| v.parse::<u64>().ok())
                    .and_then(|v| v.checked_add(1))
                    .ok_or_else(|| invalid_tool_output("metadata.agent_iteration"))
            })
            .transpose()?;

        // All fallible validation is complete. Commit the request and the
        // staged catalog together; no history or existing catalog was cloned.
        let input = upstream
            .get_mut("input")
            .and_then(Value::as_array_mut)
            .unwrap();
        // Replay the exact native items, including opaque reasoning, to the same
        // owner. Only the local lookup results are synthesized.
        input.append(continuation.as_array_mut().unwrap());
        if let Some(next) = next_iteration {
            upstream["metadata"]["agent_iteration"] = json!(next.to_string());
        }
        self.call_ids.extend(call_ids);
        self.loaded.extend(lookup_contracts.keys().cloned());
        self.lookup_contracts.extend(lookup_contracts);
        self.rendered_schema_bytes = rendered_schema_bytes;
        self.continuation_bytes = continuation_bytes;
        self.prior_messages.extend(
            items
                .iter()
                .filter(|item| {
                    matches!(
                        item["type"].as_str(),
                        Some("message" | "reasoning" | "web_search_call")
                    )
                })
                .cloned(),
        );
        self.rounds += 1;
        Ok(true)
    }

    #[cfg(test)]
    fn finish(&self, response: &mut Value) {
        self.finish_preserving_native_call(response, None);
    }

    pub(in crate::gateway) fn finish_preserving_native_call(
        &self,
        response: &mut Value,
        released_index: Option<usize>,
    ) -> bool {
        let completed = response["status"] == "completed";
        let reusable = completed
            && response["output"]
                .as_array()
                .is_some_and(|items| !items.iter().any(native::is_lookup));
        if reusable && let Some(native) = self.native.as_ref() {
            native.replay.confirm(response, &self.prior_messages);
        }
        if let Some(items) = response.get_mut("output").and_then(Value::as_array_mut) {
            let mut index = 0;
            items.retain(|item| {
                let released = released_index == Some(index);
                index += 1;
                if self.is_native() {
                    return !native::is_lookup(item)
                        && (completed
                            || released
                            || !matches!(
                                item["type"].as_str(),
                                Some("function_call" | "custom_tool_call")
                            ));
                }
                local_lookup_envelope(item).is_none()
            });
            items.splice(0..0, self.prior_messages.iter().cloned());
        }
        reusable
    }

    pub(in crate::gateway) fn is_native(&self) -> bool {
        self.native.is_some()
    }

    pub(in crate::gateway) fn capture_continuation_context(
        &self,
        upstream: &Value,
        tool_use: &mut ToolUseDiagnostics,
    ) {
        if self.is_native() {
            tool_use.capture_forwarded_catalog(upstream);
        } else {
            capture_bps_context(upstream, tool_use);
        }
    }

    pub(in crate::gateway) fn siwc_catalog(&self) -> Option<&dyn NativeCatalog> {
        self.native.as_ref().map(|_| self as &dyn NativeCatalog)
    }

    pub(in crate::gateway) fn retained_native_prefix_len(&self) -> usize {
        self.prior_messages.len()
    }

    pub(in crate::gateway) fn record(&self, tool_use: &mut ToolUseDiagnostics) {
        if let Some(catalog) = tool_use.basis_points_catalog.as_mut() {
            catalog.discovery_rounds = self.rounds;
            catalog.loaded_tool_count =
                (self.loaded.len() + native::inherited_count(self)).min(u16::MAX as usize) as u16;
            if let Some(bytes) = self.rendered_schema_bytes {
                catalog.rendered_schema_bytes = bytes;
            }
        }
    }
}

fn lookup<'a>(
    tools: &'a [ClientTool],
    arguments: &Value,
) -> Result<Vec<&'a ClientTool>, AdapterError> {
    checked_lookup(tools, arguments)
        .map_err(|_| invalid_tool_output("output.relay.catalog.arguments"))
}

fn checked_lookup<'a>(
    tools: &'a [ClientTool],
    arguments: &Value,
) -> Result<Vec<&'a ClientTool>, CatalogLookupIssue> {
    use CatalogLookupIssue::*;
    let arguments = arguments.as_object().ok_or(NotObject)?;
    if arguments
        .keys()
        .any(|key| !matches!(key.as_str(), "names" | "query" | "limit"))
    {
        return Err(UnknownField);
    }
    if let Some(names) = arguments.get("names") {
        if arguments.len() != 1 {
            return Err(MixedForms);
        }
        let names = names
            .as_array()
            .filter(|names| !names.is_empty() && names.len() <= MAX_LOOKUP_TOOLS)
            .ok_or(InvalidNames)?;
        let mut selected = Vec::new();
        for name in names {
            let name = name
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or(InvalidNames)?;
            let tool = tools
                .iter()
                .find(|tool| tool.matches_key(name))
                .ok_or(UnknownName)?;
            if !selected
                .iter()
                .any(|selected: &&ClientTool| selected.matches_key(name))
            {
                selected.push(tool);
            }
        }
        return Ok(selected);
    }
    let query = arguments
        .get("query")
        .ok_or(MissingSelector)?
        .as_str()
        .filter(|query| !query.trim().is_empty() && query.len() <= 500)
        .ok_or(InvalidQuery)?;
    let limit = match arguments.get("limit") {
        Some(value) => value
            .as_u64()
            .filter(|limit| (1..=MAX_LOOKUP_TOOLS as u64).contains(limit))
            .ok_or(InvalidLimit)? as usize,
        None => 5,
    };
    let terms = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let mut matches = Vec::<(usize, String, &ClientTool)>::with_capacity(limit);
    for tool in tools {
        let key = tool.key();
        let name = key.to_lowercase();
        let mut schema = None;
        let score = terms
            .iter()
            .map(|term| {
                // Terms cannot span the space between the name and declaration.
                // A name match already earns both the text and name weights.
                if name.contains(term) {
                    4
                } else {
                    usize::from(
                        schema
                            .get_or_insert_with(|| tool.serialized_spec.to_lowercase())
                            .contains(term),
                    )
                }
            })
            .sum::<usize>();
        if score == 0 {
            continue;
        }
        // Keep only the requested top results, reusing each exact key for ties.
        // Insert after equal entries to preserve the original stable ordering.
        let position = matches.partition_point(|(other_score, other_key, _)| {
            other_score > &score || (other_score == &score && other_key <= &key)
        });
        if position < limit {
            if matches.len() == limit {
                matches.pop();
            }
            matches.insert(position, (score, key, tool));
        }
    }
    Ok(matches.into_iter().map(|(_, _, tool)| tool).collect())
}

#[cfg(test)]
mod tests;
