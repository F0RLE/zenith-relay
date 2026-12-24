use serde_json::{Value, json};
use zenith_relay_core::ToolUseDiagnostics;
use zenith_relay_core::usage::ToolCatalogRepresentation;

pub(super) fn document(tools: &ToolUseDiagnostics) -> Value {
    // Older rows only identify BPS when they retain its catalog-specific fields.
    let catalog = tools.basis_points_catalog.as_ref().map(|catalog| json!({
        "representation": catalog.representation.or_else(|| {
            (catalog.selection_reason.is_some() || catalog.relay_tool_instruction_bytes.is_some())
                .then_some(ToolCatalogRepresentation::PromptTextNotNativeToolsArray)
        }),
        "mode": (["full", "compact", "discovery"].contains(&catalog.mode.as_str()).then_some(catalog.mode.as_str())),
        "selectionReason": catalog.selection_reason,
        "relayToolInstructionBytes": catalog.relay_tool_instruction_bytes,
        "fullSchemaBytes": catalog.full_schema_bytes, "renderedSchemaBytes": catalog.rendered_schema_bytes,
        "catalogPromptBytes": catalog.catalog_prompt_bytes, "loadedToolCount": catalog.loaded_tool_count,
        "lookup": catalog.lookup,
        "discoveryRounds": catalog.discovery_rounds, "discoveryLatencyMs": catalog.discovery_latency_ms,
        "discoveryInputTokens": catalog.discovery_input_tokens, "discoveryOutputTokens": catalog.discovery_output_tokens,
    }));
    let policy_catalog = json!({
        "stage": "after_tool_policy_before_transport_encoding",
        "toolCount": tools.forwarded_tool_count,
        "schemaBytes": tools.forwarded_schema_bytes,
        "filteredToolCount": tools.filtered_tool_count,
    });
    json!({
        "clientToolCount": tools.client_tool_count, "policyCatalog": policy_catalog,
        "clientWebSearchDeclared": tools.client_web_search_declared,
        "toolCallCount": tools.tool_call_count, "upstreamToolCallCount": tools.upstream_tool_call_count,
        "toolCallsReadyMs": tools.tool_calls_ready_ms, "terminalOutput": tools.terminal_output,
        "clientSchemaBytes": tools.client_schema_bytes,
        "clientContext": tools.client_context, "upstreamContext": tools.upstream_context,
        "toolChoice": tools.tool_choice, "requestedParallelToolCalls": tools.requested_parallel_tool_calls,
        "textOutput": tools.text_output,
        "policyMode": tools.policy_mode, "policyOutcome": tools.policy_outcome,
        "policyFallback": tools.policy_fallback, "deferredToolSearch": tools.deferred_tool_search,
        "catalog": catalog,
    })
}
