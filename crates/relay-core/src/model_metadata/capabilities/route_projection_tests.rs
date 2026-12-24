use super::*;
use crate::{CapabilityStatus, ModelEndpointCapability, ProtocolFeature};
use serde_json::json;

fn endpoint(features: Value) -> ModelEndpointCapability {
    serde_json::from_value(json!({
        "modelId":"synthetic-model","upstreamWireApi":"responses",
        "status":"declared","origin":"catalog","checkedAtMs":1,"features":features
    }))
    .unwrap()
}

#[test]
fn tool_references_do_not_cross_protocols_probes_or_tool_denials() {
    let reference = ModelCapabilities::unknown_model();
    let mut route = endpoint(json!({"tool_references":"confirmed"}));
    let supports =
        |route: &ModelEndpointCapability| reference.for_route(Some(route)).messages_tool_references;
    assert!(!supports(&route));
    route.upstream_wire_api = crate::WireApi::Messages;
    assert!(supports(&route));
    route.origin = crate::CapabilityOrigin::GenerationProbe;
    assert!(!supports(&route));
    route.origin = crate::CapabilityOrigin::Manual;
    route.status = CapabilityStatus::Unsupported;
    assert!(!supports(&route));
    route.status = CapabilityStatus::Confirmed;
    route.features.insert(
        ProtocolFeature::FunctionTools,
        CapabilityStatus::Unsupported,
    );
    assert!(!supports(&route));
}

#[test]
fn selected_route_denials_reach_the_typed_capabilities_without_mutating_the_reference() {
    let reference = ModelCapabilities {
        tool_call: Some(true),
        parallel_tool_call: Some(true),
        tool_choice: Some(true),
        structured_output: Some(true),
        streaming: Some(true),
        reasoning: Some(true),
        reasoning_effort_levels: vec!["low".into(), "high".into()],
        ..Default::default()
    };
    let original = reference.clone();
    let route = endpoint(json!({
        "function_tools":"unsupported","tool_choice":"unsupported",
        "structured_output":"unsupported","streaming":"unsupported","reasoning":"unsupported"
    }));
    let effective = reference.for_route(Some(&route));
    assert_eq!(effective.tool_call, Some(false));
    assert_eq!(effective.parallel_tool_call, Some(false));
    assert_eq!(effective.tool_choice, Some(false));
    assert_eq!(effective.structured_output, Some(false));
    assert_eq!(effective.streaming, Some(false));
    assert_eq!(effective.reasoning, Some(false));
    assert!(effective.reasoning_effort_levels.is_empty());
    assert_eq!(reference, original);
    assert_eq!(effective.for_route(Some(&route)), effective);
}

#[test]
fn exact_route_evidence_fills_unknown_controls_without_inventing_a_default_effort() {
    let reference = ModelCapabilities::unknown_model();
    let unknown = reference.for_route(Some(&endpoint(json!({}))));
    assert_eq!(unknown.tool_call, None);
    assert_eq!(unknown.streaming, None);
    assert_eq!(unknown.reasoning, None);
    let known = reference.for_route(Some(&endpoint(json!({
        "function_tools":"confirmed","streaming":"declared","reasoning":"declared"
    }))));
    assert_eq!(known.tool_call, Some(true));
    assert_eq!(known.streaming, Some(true));
    assert_eq!(known.reasoning, Some(true));
    assert!(known.reasoning_effort_levels.is_empty());
    assert_eq!(known.default_reasoning_effort, None);

    let mut route = endpoint(json!({}));
    route.reasoning_efforts = vec!["high".into()];
    let projection = reference.project_route(Some(&route));
    assert_eq!(
        projection.features[&ProtocolFeature::Reasoning],
        CapabilityStatus::Declared
    );
    let effort = projection.capabilities;
    assert_eq!(effort.reasoning, Some(true));
    assert_eq!(effort.reasoning_effort_levels, ["high"]);
    assert_eq!(effort.default_reasoning_effort, None);
    assert_eq!(reference.reasoning, None);
}

#[test]
fn projection_preserves_confirmed_evidence_and_limits_without_rewriting_modalities() {
    let reference = ModelCapabilities {
        input_modalities: vec!["text".into(), "image".into(), "audio".into()],
        context_limit: Some(32_000),
        input_limit: Some(28_000),
        output_limit: Some(8_000),
        ..Default::default()
    };
    let mut route = endpoint(json!({
        "function_tools":"confirmed","message_threads":"confirmed","images":"unsupported"
    }));
    route.token_limits = ModelTokenLimits {
        context: Some(16_000),
        input: Some(12_000),
        output: None,
    };
    let projection = reference.project_route(Some(&route));
    assert_eq!(
        projection.features[&ProtocolFeature::FunctionTools],
        CapabilityStatus::Confirmed
    );
    assert_eq!(
        projection.features[&ProtocolFeature::MessageThreads],
        CapabilityStatus::Confirmed
    );
    assert!(projection.is_unsupported(ProtocolFeature::Images));
    let projected = projection.capabilities;
    assert_eq!(projected.input_modalities, reference.input_modalities);
    assert_eq!(projected.context_limit, Some(16_000));
    assert_eq!(projected.input_limit, Some(12_000));
    assert_eq!(projected.output_limit, Some(8_000));
}

#[test]
fn missing_endpoint_efforts_inherit_reference_but_resolved_empty_efforts_do_not() {
    let reference = ModelCapabilities {
        reasoning_effort_levels: vec!["low".into(), "Very high".into()],
        default_reasoning_effort: Some("extra-high".into()),
        ..Default::default()
    };
    let mut route = endpoint(json!({"reasoning":"confirmed"}));
    let inherited = reference.project_route(Some(&route));
    assert_eq!(
        inherited.capabilities.reasoning_effort_levels,
        ["low", "xhigh"]
    );
    assert_eq!(
        inherited.capabilities.default_reasoning_effort.as_deref(),
        Some("xhigh")
    );
    assert_eq!(
        inherited.features[&ProtocolFeature::Reasoning],
        CapabilityStatus::Confirmed
    );

    route.reasoning_efforts = vec!["VERY_HIGH".into(), "medium".into()];
    assert_eq!(
        reference.for_route(Some(&route)).reasoning_effort_levels,
        ["xhigh"]
    );

    let resolved = reference.project_resolved_route(&route.features, vec![], Default::default());
    assert!(resolved.capabilities.reasoning_effort_levels.is_empty());
    assert!(resolved.capabilities.reasoning_effort_conflict);
    assert_eq!(resolved.capabilities.reasoning, Some(true));
    assert_eq!(resolved.capabilities.default_reasoning_effort, None);
}

#[test]
fn route_declarations_do_not_revive_explicit_reference_exclusions() {
    let reference = ModelCapabilities {
        tool_call: Some(false),
        tool_choice: Some(false),
        structured_output: Some(false),
        streaming: Some(false),
        reasoning: Some(false),
        ..Default::default()
    };
    let mut route = endpoint(json!({
        "function_tools":"confirmed","tool_choice":"declared",
        "structured_output":"confirmed","streaming":"declared","reasoning":"declared"
    }));
    route.reasoning_efforts = vec!["high".into()];
    let effective = reference.for_route(Some(&route));
    for feature in [
        ProtocolFeature::FunctionTools,
        ProtocolFeature::ToolChoice,
        ProtocolFeature::StructuredOutput,
        ProtocolFeature::Streaming,
        ProtocolFeature::Reasoning,
    ] {
        assert_eq!(
            effective.protocol_features()[&feature],
            CapabilityStatus::Unsupported
        );
    }
    assert!(effective.reasoning_effort_levels.is_empty());
}
