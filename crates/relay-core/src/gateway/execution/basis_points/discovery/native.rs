//! SIWC uses real native tools, not the BPS run_officejs envelope.
//! Only the read-only catalog function is executed here; client calls stay native.
use super::super::catalog::{client_tool_call_name, declared_tools};
use super::*;
use crate::runtime::siwc_socket::SocketCatalogTools;
use crate::usage::{CatalogLookupDiagnostics, ToolCatalogRepresentation};

pub(in crate::gateway) const NATIVE_LOOKUP: &str = "relay_catalog";

pub(super) struct NativeSettings {
    parallel: bool,
    namespaces: BTreeMap<String, serde_json::Map<String, Value>>,
    // Available on this physical dispatch, but not declared in its full body.
    inherited: BTreeSet<String>,
    pub(super) lookup_observation: Option<CatalogLookupDiagnostics>,
    pub(super) replay: CatalogReplay,
}

impl NativeSettings {
    fn proof(&self, tool: &ClientTool) -> [u8; 32] {
        let namespace = tool
            .namespace
            .as_deref()
            .map(|name| (name, self.namespaces.get(name)));
        SocketCatalogTools::proof(&tool.spec, namespace)
    }
}

impl NativeCatalog for DiscoverySession {
    fn replay(&self) -> &CatalogReplay {
        &self
            .native
            .as_ref()
            .expect("native catalog dispatch")
            .replay
    }

    fn restore_tools(
        &self,
        remembered: &SocketCatalogTools,
        input: &[Value],
    ) -> Option<(Value, SocketCatalogTools)> {
        let native = self.native.as_ref()?;
        let mut restored = self
            .tools
            .iter()
            .filter_map(|tool| {
                let proof = remembered.get(&tool.name, tool.namespace.as_deref())?;
                (!self.loaded.contains(&tool.key()) && native.proof(tool) == proof)
                    .then_some((tool, proof))
            })
            .collect::<Vec<_>>();
        let mut groups = restored
            .iter()
            .filter_map(|(tool, _)| tool.namespace.as_deref())
            .collect::<BTreeSet<_>>();
        if !groups.is_empty() {
            let active = self
                .tools
                .iter()
                .filter_map(|tool| Some(((tool.namespace.as_deref()?, tool.name.as_str()), tool)))
                .filter(|((group, _), tool)| {
                    groups.contains(group) && self.loaded.contains(&tool.key())
                })
                .collect::<BTreeMap<_, _>>();
            // Re-declaring a namespace must not lose or rewrite any members
            // already present in the full history of this request.
            for group in input
                .iter()
                .filter(|item| item["type"] == "additional_tools")
                .flat_map(|item| item["tools"].as_array().into_iter().flatten())
                .filter(|tool| tool["type"] == "namespace")
            {
                let Some(name) = group["name"].as_str().filter(|name| groups.contains(name)) else {
                    continue;
                };
                let compatible = group["tools"].as_array().is_some_and(|members| {
                    members.iter().all(|member| {
                        member["name"]
                            .as_str()
                            .and_then(|member_name| active.get(&(name, member_name)))
                            .zip(member.as_object())
                            .is_some_and(|(tool, definition)| {
                                native.proof(tool)
                                    == SocketCatalogTools::proof(
                                        definition,
                                        Some((name, group.as_object())),
                                    )
                            })
                    })
                });
                if !compatible {
                    groups.remove(name);
                }
            }
            restored.retain(|(tool, _)| {
                tool.namespace
                    .as_deref()
                    .is_none_or(|group| groups.contains(group))
            });
        }
        if restored.is_empty() {
            return None;
        }
        let proofs = SocketCatalogTools::from_proofs(restored.into_iter().map(|(tool, proof)| {
            (
                SocketCatalogTools::key(&tool.name, tool.namespace.as_deref()),
                proof,
            )
        }));
        let definitions = self
            .tools
            .iter()
            .filter(|tool| {
                proofs.get(&tool.name, tool.namespace.as_deref()).is_some()
                    || (tool
                        .namespace
                        .as_deref()
                        .is_some_and(|name| groups.contains(name))
                        && self.loaded.contains(&tool.key()))
            })
            .collect();
        let declaration = additional(declarations(definitions, native));
        (crate::gateway::request_body::retained_request_bytes(&declaration)
            <= MAX_CONTINUATION_BYTES)
            .then_some((declaration, proofs))
    }
}

fn eligible_tools(request: &Value) -> Option<Vec<ClientTool>> {
    // A local lookup must not weaken a forced/allowed/required client choice.
    // Such requests keep their exact native catalog and selection semantics.
    if request
        .get("tool_choice")
        .is_some_and(|choice| choice != "auto")
        || history_uses_lookup_name(request)
    {
        return None;
    }
    let tools = client_tools(request).ok()?;
    (tools.len() >= 24
        && tools
            .iter()
            .map(|tool| tool.serialized_spec.len())
            .sum::<usize>()
            >= 24 * 1024
        && !tools
            .iter()
            .any(|tool| tool.namespace.is_none() && tool.name == NATIVE_LOOKUP))
    .then_some(tools)
}

fn history_uses_lookup_name(request: &Value) -> bool {
    request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| match item["type"].as_str() {
            Some("additional_tools") => {
                item["tools"].as_array().into_iter().flatten().any(|tool| {
                    matches!(tool["type"].as_str(), Some("function" | "custom"))
                        && tool["name"] == NATIVE_LOOKUP
                })
            }
            Some("function_call" | "custom_tool_call") => {
                item["name"] == NATIVE_LOOKUP && item.get("namespace").is_none_or(Value::is_null)
            }
            _ => false,
        })
}

fn tool_spec(tool: &ClientTool) -> Value {
    let mut spec = Value::Object((*tool.spec).clone());
    // Deferral is implemented locally, not by the unsupported provider search.
    spec.as_object_mut().unwrap().remove("defer_loading");
    spec
}

fn declarations(tools: Vec<&ClientTool>, settings: &NativeSettings) -> Vec<Value> {
    let mut bare = Vec::new();
    let mut groups: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for tool in tools {
        if let Some(namespace) = tool.namespace.as_deref() {
            groups.entry(namespace).or_default().push(tool_spec(tool));
        } else {
            bare.push(tool_spec(tool));
        }
    }
    for (name, tools) in groups {
        let mut group = settings.namespaces.get(name).cloned().unwrap_or_default();
        group.insert("type".into(), json!("namespace"));
        group.insert("name".into(), json!(name));
        group.insert("tools".into(), Value::Array(tools));
        bare.push(Value::Object(group));
    }
    bare
}

fn additional(tools: Vec<Value>) -> Value {
    let mut item = json!({"type":"additional_tools","role":"developer"});
    item["tools"] = Value::Array(tools);
    item
}

fn lookup_declaration() -> Value {
    json!({"type":"function","name":NATIVE_LOOKUP,
        "description":"Load missing definitions only. Call available tools directly. Send exactly one form: names alone, or query with optional limit. Omit unused fields, including nulls.",
        "parameters":{"type":"object","properties":{
            "names":{"type":"array","description":"Batch exact namespace.name keys from the index; use name alone for an empty namespace.","items":{"type":"string","minLength":1},"minItems":1,"maxItems":MAX_LOOKUP_TOOLS},
            "query":{"type":"string","description":"Keywords only if names are unknown; at most 500 UTF-8 bytes.","minLength":1,"maxLength":500},
            "limit":{"type":"integer","description":"Only with query. Defaults to 5.","minimum":1,"maximum":MAX_LOOKUP_TOOLS}
        },"additionalProperties":false},"strict":false})
}

fn native_lookup<'a>(
    tools: &'a [ClientTool],
    arguments: &Value,
) -> Result<(bool, Vec<&'a ClientTool>), CatalogLookupIssue> {
    let text = arguments.as_str().ok_or(CatalogLookupIssue::InvalidJson)?;
    let args = crate::strict_json::parse(text).map_err(|error| match error {
        crate::strict_json::ParseError::DuplicateField => CatalogLookupIssue::DuplicateField,
        crate::strict_json::ParseError::Invalid => CatalogLookupIssue::InvalidJson,
    })?;
    checked_lookup(tools, &args).map(|tools| (args.get("names").is_some(), tools))
}

fn correction(issue: CatalogLookupIssue) -> &'static str {
    use CatalogLookupIssue::*;
    match issue {
        UnknownName => {
            "Use exact namespace.name keys from the index, bare names for top-level tools, or search with query."
        }
        InvalidLimit => "With query, omit limit or use an integer from 1 to 8.",
        InvalidQuery => "Use nonempty search keywords up to 500 UTF-8 bytes.",
        InvalidNames => "Send names as an array of 1-8 nonempty exact tool keys.",
        _ => {
            "Send one JSON object: {\"names\":[\"namespace.name\"]} or {\"query\":\"keywords\",\"limit\":5}. No extra, null or repeated fields."
        }
    }
}

pub(in crate::gateway::execution) struct PreparedDiscovery {
    pub body: Value,
    pub session: Option<DiscoverySession>,
    pub relay_prefix_items: usize,
}

/// Reuse the exact declarations inspected before SIWC normalizes the request.
pub(in crate::gateway::execution) struct CatalogRequest {
    original: Value,
    tools: Vec<ClientTool>,
}

impl CatalogRequest {
    pub(in crate::gateway::execution) fn select(
        request: &Value,
        budget: &crate::scheduler::rotation::SharedRequestBudget,
    ) -> Option<Self> {
        if !has_lookup_budget(budget) {
            return None;
        }
        Some(Self {
            tools: eligible_tools(request)?,
            original: request.clone(),
        })
    }

    pub(in crate::gateway::execution) fn prepare_dispatch(
        self,
        upstream: &Value,
        budget: &crate::scheduler::rotation::SharedRequestBudget,
        tool_use: &mut ToolUseDiagnostics,
    ) -> Result<(bool, PreparedDiscovery), AdapterError> {
        let Self {
            mut original,
            tools,
        } = self;
        // SIWC normalizes the upstream stream flag. Preserve the client's
        // choice, not a second copy of its entire history for the response.
        let stream = original["stream"] == true;
        let prepared = if has_lookup_budget(budget) {
            let input = original
                .get_mut("input")
                .map(Value::take)
                .unwrap_or_default();
            prepare_catalog(&original, input, upstream, tools, Some(tool_use))?
        } else {
            passthrough(upstream)
        };
        Ok((stream, prepared))
    }
}

pub(in crate::gateway::execution) fn prepare_summary_prefix(
    body: &mut Value,
    budget: &crate::scheduler::rotation::SharedRequestBudget,
) -> usize {
    if has_lookup_budget(budget)
        && let Some(tools) = eligible_tools(body)
        && let Ok(prepared) = prepare_catalog(body, body["input"].clone(), body, tools, None)
    {
        *body = prepared.body;
        return prepared.relay_prefix_items;
    }
    0
}

fn has_lookup_budget(budget: &crate::scheduler::rotation::SharedRequestBudget) -> bool {
    budget.with_budget(|budget| budget.remaining() >= 2)
}

fn passthrough(upstream: &Value) -> PreparedDiscovery {
    PreparedDiscovery {
        body: upstream.clone(),
        session: None,
        relay_prefix_items: 0,
    }
}

fn prepare_catalog(
    original: &Value,
    original_input: Value,
    upstream: &Value,
    tools: Vec<ClientTool>,
    tool_use: Option<&mut ToolUseDiagnostics>,
) -> Result<PreparedDiscovery, AdapterError> {
    let mut settings = NativeSettings {
        parallel: original.get("parallel_tool_calls") != Some(&Value::Bool(false)),
        namespaces: BTreeMap::new(),
        inherited: BTreeSet::new(),
        lookup_observation: None,
        replay: CatalogReplay::new(&original["tools"]),
    };
    for value in original_input
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "additional_tools")
        .flat_map(|item| item["tools"].as_array().into_iter().flatten())
        .chain(original["tools"].as_array().into_iter().flatten())
        .filter(|tool| tool["type"] == "namespace")
    {
        if let (Some(name), Some(spec)) = (value["name"].as_str(), value.as_object()) {
            let mut spec = spec.clone();
            spec.remove("tools");
            settings.namespaces.insert(name.to_owned(), spec);
        }
    }
    // Unsupported local schema dialects must not break native forwarding.
    if tools
        .iter()
        .any(|tool| tool.validate_parameter_schema().is_err())
    {
        return Ok(passthrough(upstream));
    }
    let tool_refs = tools.iter().collect::<Vec<_>>();
    let eager = loaded_names(&tool_refs, &Value::Null);
    let mut loaded = eager.clone();
    let index = super::super::presentation::catalog_index(&tool_refs);
    let instructions = format!(
        "Relay local tool catalog. Call tools with available definitions directly, including tools loaded on earlier turns. Never look them up again. For the next action, load all missing tools you can identify in one {NATIVE_LOOKUP} call with {{\"names\":[\"exact.qualified.name\"]}} (1-8 names), or {{\"query\":\"keywords\",\"limit\":5}} if names are unknown. Results in loaded or already_available are ready to call by their original names and namespaces. This helper only loads definitions; do not use it for client operations or text-only answers. Index groups kind, namespace and names; an empty namespace means a top-level tool. Index: {index}"
    );
    let original_input = match original_input {
        Value::Array(input) => input,
        Value::String(text) => vec![json!({"role":"user","content":text})],
        _ => Vec::new(),
    };
    let mut input = Vec::with_capacity(original_input.len() + CatalogReplay::HEADER_ITEMS);
    input.push(json!({"role":"developer","content":instructions}));
    let mut historical = BTreeMap::new();
    let mut call_ids = BTreeSet::new();
    for item in original_input {
        if item["type"] == "additional_tools" {
            for tool in declared_tools(item.get("tools"))? {
                loaded.insert(tool.key());
                historical.insert(tool.key(), tool.serialized_spec.to_string());
            }
        }
        if matches!(
            item["type"].as_str(),
            Some("function_call" | "custom_tool_call")
        ) {
            let name = item
                .as_object()
                .map(client_tool_call_name)
                .unwrap_or_default();
            if let Some(id) = item["call_id"].as_str() {
                call_ids.insert(id.to_string());
            }
            if !loaded.contains(&name)
                && let Some(tool) = tools.iter().find(|tool| tool.matches_key(&name))
            {
                // The eager declaration is prepended at slot zero below.
                settings.replay.generated_declaration(1 + input.len());
                input.push(additional(declarations(vec![tool], &settings)));
                historical.insert(name.clone(), tool.serialized_spec.to_string());
                loaded.insert(name);
            }
        }
        input.push(item);
    }
    // Preserve explicit historical loading in place. Current declarations take
    // precedence only at the tail, without rewriting a past call's definition.
    let changed = tools
        .iter()
        .filter(|tool| {
            historical
                .get(&tool.key())
                .is_some_and(|spec| spec != tool.serialized_spec.as_ref())
        })
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        input.push(additional(declarations(changed, &settings)));
    }
    // The native fallback's history and declarations are replaced, not cloned.
    let mut body = Value::Object(
        upstream
            .as_object()
            .expect("SIWC request object")
            .iter()
            .map(|(key, value)| {
                let value = if matches!(key.as_str(), "input" | "tools") {
                    Value::Null
                } else {
                    value.clone()
                };
                (key.clone(), value)
            })
            .collect(),
    );
    let root = original["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| {
            !matches!(
                tool["type"].as_str(),
                Some("function" | "custom" | "namespace")
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut prefix = declarations(
        tools
            .iter()
            .filter(|tool| eager.contains(&tool.key()))
            .collect(),
        &settings,
    );
    prefix.push(lookup_declaration());
    // Keep the helper/eager declarations at the same prefix on every turn.
    // Letting the ordinary root converter append them after historical tools
    // would move this block whenever the client appends another input item.
    input.insert(0, additional(prefix));
    body["tools"] = Value::Array(root);
    body["input"] = Value::Array(input);
    // A summary uses the same inert prefix, but doesn't own a discovery run.
    let Some(tool_use) = tool_use else {
        return Ok(PreparedDiscovery {
            body,
            session: None,
            relay_prefix_items: CatalogReplay::HEADER_ITEMS,
        });
    };
    crate::providers::chatgpt::prepare_siwc_request(&mut body)?;
    let rendered_schema_bytes = tool_use
        .client_context
        .is_some()
        .then(|| loaded_schema_bytes(&tools, &loaded));
    if let Some(rendered_schema_bytes) = rendered_schema_bytes {
        tool_use.basis_points_catalog = Some(crate::usage::BasisPointsCatalogDiagnostics {
            mode: "discovery".into(),
            representation: Some(ToolCatalogRepresentation::NativeAdditionalTools),
            full_schema_bytes: tools.iter().map(|tool| tool.schema_bytes(true)).sum(),
            rendered_schema_bytes,
            catalog_prompt_bytes: instructions.len() as u64,
            loaded_tool_count: loaded.len().min(u16::MAX as usize) as u16,
            ..Default::default()
        });
    }
    let prewarm = body.pointer("/prompt_cache_options/prewarm") == Some(&Value::Bool(true));
    let session = (!prewarm).then(|| DiscoverySession {
        model: original["model"].as_str().unwrap_or_default().to_owned(),
        tools,
        loaded,
        rendered_schema_bytes,
        lookup_contracts: BTreeMap::new(),
        call_ids,
        rounds: 0,
        continuation_bytes: 0,
        prior_messages: Vec::new(),
        prompt_prefix: None,
        preload_checkpoint: None,
        native: Some(settings),
    });
    // `additional_tools` and the catalog instruction at indices 0 and 1
    // were inserted above. No client item can claim this provenance.
    Ok(PreparedDiscovery {
        body,
        session,
        relay_prefix_items: CatalogReplay::HEADER_ITEMS,
    })
}

pub(super) fn is_lookup(item: &Value) -> bool {
    item["type"] == "function_call"
        && item["name"] == NATIVE_LOOKUP
        && item.get("namespace").is_none_or(Value::is_null)
}

pub(super) fn observe_dispatch_tools(
    session: &mut DiscoverySession,
    loaded: Option<SocketCatalogTools>,
) {
    let Some(native) = session.native.as_mut() else {
        return;
    };
    native.inherited.clear();
    if let Some(loaded) = loaded {
        native.inherited = session
            .tools
            .iter()
            .filter_map(|tool| {
                let proof = loaded.get(&tool.name, tool.namespace.as_deref())?;
                let key = tool.key();
                (!session.loaded.contains(&key) && native.proof(tool) == proof).then_some(key)
            })
            .collect();
    }
    update_schema_count(session);
}

pub(super) fn inherited_count(session: &DiscoverySession) -> usize {
    session
        .native
        .as_ref()
        .map_or(0, |native| native.inherited.len())
}

fn update_schema_count(session: &mut DiscoverySession) {
    if session.rendered_schema_bytes.is_some() {
        let inherited = &session.native.as_ref().unwrap().inherited;
        session.rendered_schema_bytes = Some(
            session
                .tools
                .iter()
                .filter(|tool| {
                    let key = tool.key();
                    session.loaded.contains(&key) || inherited.contains(&key)
                })
                .map(|tool| tool.schema_bytes(false))
                .sum(),
        );
    }
}

fn visible_lookup_item(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("message" | "reasoning" | "web_search_call")
    )
}

/// A done item may be published before terminal only when later calls cannot
/// violate a single-call policy. The stream still proves index/terminal order.
pub(in crate::gateway) fn can_stream_call(session: &DiscoverySession, item: &Value) -> bool {
    session
        .native
        .as_ref()
        .is_some_and(|native| native.parallel)
        && matches!(
            item["type"].as_str(),
            Some("function_call" | "custom_tool_call")
        )
        && item["id"].as_str().is_some_and(|id| !id.trim().is_empty())
        && item
            .get("namespace")
            .is_none_or(|value| value.is_null() || value.is_string())
        && !is_lookup(item)
        && validate_call(session, item).is_ok()
}

fn validate_call<'a>(session: &DiscoverySession, item: &'a Value) -> Result<&'a str, AdapterError> {
    validate_tool_completion(item)?;
    let id = item["call_id"]
        .as_str()
        .filter(|id| !id.trim().is_empty() && !session.call_ids.contains(*id))
        .ok_or_else(|| invalid_tool_output("output.call_id"))?;
    if is_lookup(item) {
        return Ok(id);
    }
    let name = client_tool_call_name(item.as_object().unwrap());
    let tool = session
        .tools
        .iter()
        .find(|tool| {
            tool.matches_key(&name)
                && (session.loaded.contains(&name)
                    || session.native.as_ref().unwrap().inherited.contains(&name))
        })
        .ok_or_else(|| invalid_tool_output("output.tool.name"))?;
    if item["name"].as_str() != Some(tool.name.as_str())
        || item.get("namespace").and_then(Value::as_str) != tool.namespace.as_deref()
    {
        return Err(invalid_tool_output("output.tool.namespace"));
    }
    if tool.kind == "function" && item["type"] == "function_call" {
        let args = item["arguments"]
            .as_str()
            .and_then(|args| crate::strict_json::parse(args).ok())
            .filter(Value::is_object)
            .ok_or_else(|| invalid_tool_output("output.tool.arguments"))?;
        if let Some(schema) = super::super::schema::parameter_schema(tool) {
            super::super::schema::validate(&args, schema)?;
        }
    } else if tool.kind != "custom"
        || item["type"] != "custom_tool_call"
        || !item["input"].is_string()
    {
        return Err(invalid_tool_output("output.tool.type"));
    }
    Ok(id)
}

pub(super) fn advance(
    session: &mut DiscoverySession,
    response: &Value,
    upstream: &mut Value,
) -> Result<bool, AdapterError> {
    let items = response["output"]
        .as_array()
        .ok_or_else(|| invalid_tool_output("response.output"))?;
    if response["status"] == "incomplete" {
        return Ok(false);
    }
    if items.is_empty()
        && crate::gateway::streaming::is_empty_responses_terminal(
            &json!({"type":"response.completed","response":response}),
            false,
            0,
        )
    {
        return Err(invalid_tool_output("response.output"));
    }
    let calls = items
        .iter()
        .filter(|item| {
            matches!(
                item["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            )
        })
        .collect::<Vec<_>>();
    if session
        .native
        .as_ref()
        .is_some_and(|native| !native.parallel)
        && calls.len() > 1
    {
        return Err(invalid_tool_output("output.parallel_tool_calls"));
    }
    let mut ids = BTreeSet::new();
    for item in &calls {
        if !ids.insert(validate_call(session, item)?) {
            return Err(invalid_tool_output("output.call_id"));
        }
    }
    let lookups = calls
        .iter()
        .filter(|item| is_lookup(item))
        .copied()
        .collect::<Vec<_>>();
    if lookups.is_empty() {
        return Ok(false);
    }
    if response["status"] != "completed"
        || lookups.len() > MAX_LOOKUP_TOOLS
        || session.rounds >= MAX_LOOKUP_ROUNDS
    {
        return Err(invalid_tool_output("output.relay.catalog.limit"));
    }
    // Never execute another generation before returning already generated
    // client operations. Local lookups in a mixed response are simply hidden.
    if calls.len() != lookups.len() {
        return Ok(false);
    }
    let mut continuation = items.clone();
    let mut new_declarations = BTreeSet::new();
    let native = session.native.as_mut().expect("native lookup");
    let mut observation = session
        .rendered_schema_bytes
        .map(|_| CatalogLookupDiagnostics::default());
    for item in lookups {
        let id = item["call_id"].as_str().unwrap();
        session.call_ids.insert(id.to_owned());
        let selection = native_lookup(&session.tools, &item["arguments"]);
        let result = if let Ok((exact, selected)) = selection {
            if let Some(observation) = observation.as_mut() {
                if exact {
                    observation.exact_calls += 1;
                } else {
                    observation.search_calls += 1;
                }
            }
            let mut loaded = Vec::new();
            let mut already_available = Vec::new();
            for tool in selected {
                let key = tool.key();
                let needs_declaration = session.loaded.insert(key.clone());
                if needs_declaration {
                    new_declarations.insert(key.clone());
                }
                if needs_declaration && !native.inherited.contains(&key) {
                    loaded.push(key);
                } else {
                    already_available.push(key);
                }
            }
            if let Some(observation) = observation.as_mut() {
                observation.newly_loaded_tools += loaded.len() as u16;
                if loaded.is_empty() {
                    if already_available.is_empty() {
                        observation.no_match_calls += 1;
                    } else {
                        observation.already_available_calls += 1;
                    }
                }
            }
            let mut result = json!({"loaded":loaded});
            if !already_available.is_empty() {
                result["already_available"] = json!(already_available);
            }
            result
        } else {
            let issue = selection.unwrap_err();
            if let Some(observation) = observation.as_mut() {
                observation.invalid_calls += 1;
                *observation.invalid_reasons.entry(issue).or_default() += 1;
            }
            json!({"error":"invalid_catalog_lookup","message":correction(issue)})
        };
        continuation
            .push(json!({"type":"function_call_output","call_id":id,"output":result.to_string()}));
    }
    let mut proofs = Vec::new();
    if !new_declarations.is_empty() {
        let namespaces = session
            .tools
            .iter()
            .filter(|tool| new_declarations.contains(&tool.key()))
            .filter_map(|tool| tool.namespace.as_deref())
            .collect::<BTreeSet<_>>();
        let mut definitions = Vec::new();
        for tool in &session.tools {
            let key = tool.key();
            // Updating a namespace preserves its other loaded members. Make
            // those definitions explicit too if this round needs full replay.
            let in_namespace = tool
                .namespace
                .as_deref()
                .is_some_and(|name| namespaces.contains(name));
            let inherited = in_namespace && native.inherited.remove(&key);
            let new = inherited || new_declarations.contains(&key);
            if new || (in_namespace && session.loaded.contains(&key)) {
                definitions.push(tool);
            }
            if new {
                session.loaded.insert(key);
                proofs.push((
                    SocketCatalogTools::key(&tool.name, tool.namespace.as_deref()),
                    native.proof(tool),
                ));
            }
        }
        // A top-level tool explicitly requested in this lookup is now in the
        // full body as well; it no longer needs the socket's proof.
        native
            .inherited
            .retain(|key| !new_declarations.contains(key));
        continuation.push(additional(declarations(definitions, native)));
    }
    let continuation = Value::Array(continuation);
    let bytes = session.continuation_bytes.saturating_add(
        crate::gateway::request_body::retained_request_bytes(&continuation),
    );
    if bytes > MAX_CONTINUATION_BYTES {
        return Err(invalid_tool_output("output.relay.catalog.bytes"));
    }
    let input = upstream["input"]
        .as_array_mut()
        .ok_or_else(|| invalid_tool_output("input"))?;
    native.replay.record_lookup(
        input.len(),
        response["id"].as_str(),
        proofs,
        items
            .iter()
            .all(|item| visible_lookup_item(item) || is_lookup(item)),
    );
    let Value::Array(continuation) = continuation else {
        unreachable!()
    };
    input.extend(continuation);
    native.lookup_observation = observation;
    session.prior_messages.extend(
        items
            .iter()
            .filter(|item| visible_lookup_item(item))
            .cloned(),
    );
    session.rounds += 1;
    session.continuation_bytes = bytes;
    update_schema_count(session);
    Ok(true)
}

#[cfg(test)]
mod tests;
