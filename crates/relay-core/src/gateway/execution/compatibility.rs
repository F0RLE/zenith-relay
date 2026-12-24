use crate::gateway::request::{
    ServiceTierPolicy, candidate_protocols, codex_turn_mode, requested_reasoning_effort,
};
use crate::protocol::message_threads::MessageThread;
use crate::protocol::request_controls::explicit_reasoning_effort;
use crate::runtime::{AccountTransport, AuthenticatedKey, DefaultServiceTier, ExecutorRoute};
use crate::usage::{ReasoningConstraint, ReasoningLevel, ReasoningRejection};
use crate::{AdapterError, AdapterRequestContext, GatewayRuntime, ProtocolFeature, WireApi};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// Admission happens before a member consumes rotation credit or capacity.
pub(in crate::gateway) struct RouteCompatibility<'a> {
    pub(in crate::gateway) runtime: &'a GatewayRuntime,
    pub(in crate::gateway) key: &'a AuthenticatedKey,
    pub(in crate::gateway) model: &'a str,
    pub(in crate::gateway) client: WireApi,
    pub(in crate::gateway) request: &'a Value,
    pub(in crate::gateway) dialog: Option<&'a str>,
    pub(in crate::gateway) message_thread: Option<&'a MessageThread>,
    pub(in crate::gateway) stream: bool,
    pub(in crate::gateway) tier_policy: &'a ServiceTierPolicy,
    pub(in crate::gateway) now_ms: u64,
}

pub(in crate::gateway) fn compatible_request_routes(
    input: RouteCompatibility<'_>,
    budget: &crate::scheduler::rotation::SharedRequestBudget,
) -> (
    HashSet<String>,
    BTreeMap<String, ExecutorRoute>,
    Option<AdapterError>,
) {
    let runtime = input.runtime;
    let (mut excluded, admitted, error) = incompatible_routes(input);
    // Both HTTP and WebSocket recovery must wait for SIWC rather than reserve
    // a linked reader that the dispatch fence will reject.
    if budget.with_budget(|budget| budget.siwc_handoff()) {
        excluded.extend(
            admitted
                .keys()
                .filter(|id| !runtime.is_siwc_account(id))
                .cloned(),
        );
    }
    (excluded, admitted, error)
}

fn incompatible_routes(
    input: RouteCompatibility<'_>,
) -> (
    HashSet<String>,
    BTreeMap<String, ExecutorRoute>,
    Option<AdapterError>,
) {
    let RouteCompatibility {
        runtime,
        key,
        model,
        client,
        request,
        dialog,
        message_thread,
        stream,
        tier_policy,
        now_ms,
    } = input;
    let mut excluded = HashSet::new();
    let mut admitted = BTreeMap::new();
    let mut last_error = None;
    let thread_previous = message_thread.and_then(MessageThread::previous);
    let thread_owner = thread_previous.and_then(|id| runtime.message_thread_owner(id, now_ms));
    if thread_previous.is_some() && thread_owner.is_none() {
        return (
            excluded,
            admitted,
            Some(AdapterError::message_thread_unavailable(true)),
        );
    }
    let mut has_thread_route = false;
    let features = requested_features(request, stream);
    let effort = requested_reasoning_effort(request, client);
    let codex_mode = if client == WireApi::Responses {
        codex_turn_mode(request)
    } else {
        None
    };
    let siwc_compaction = std::cell::OnceCell::new();
    let siwc_request = std::cell::OnceCell::new();
    let mut validate_continuation = runtime.continuation_validator(&key.id, request, now_ms);
    // A picker is not an enforcement boundary. Check the same model policy
    // for every client, including Desktop's single opaque model entry.
    let reasoning_policy = if effort.is_some() || codex_mode.is_some() {
        runtime.model_reasoning_policy_levels(model)
    } else {
        None
    };
    let effort_denied_by_pool = codex_mode.is_none()
        && effort.as_deref().is_some_and(|effort| {
            reasoning_policy.as_ref().is_some_and(|levels| {
                !levels
                    .iter()
                    .any(|level| level.eq_ignore_ascii_case(effort))
            })
        });
    let rejected_effort = std::cell::OnceCell::new();
    for mut route in runtime.configured_executor_routes_unfiltered(
        key,
        model,
        candidate_protocols(client),
        stream,
    ) {
        if admitted.contains_key(&route.candidate_id) {
            continue;
        }
        // Admission and the selected attempt must see the same private
        // conversation. Never promote a routing fallback to a dialog.
        if !route.adapter.is_passthrough()
            && let Some(dialog) = dialog
        {
            route.attempt.explicit_dialog = true;
            route.attempt.client_context_id = Some(dialog.to_owned());
        }
        if let Some(thread) = message_thread {
            if !route.supports_message_threads() {
                excluded.insert(route.candidate_id);
                continue;
            }
            route.message_thread = Some(thread.clone());
            let allowed = match thread_owner.as_deref() {
                None => key.upstream_protocol.allows(WireApi::Messages),
                Some(owner) => match runtime.message_thread_route_matches(&route, owner) {
                    Ok(matches) => matches,
                    Err(error) => return (excluded, admitted, Some(error)),
                },
            };
            if !allowed {
                excluded.insert(route.candidate_id);
                continue;
            }
            has_thread_route = true;
        }
        let mut constraint = ReasoningConstraint::Adapter;
        let mut validate = || {
            if effort_denied_by_pool {
                constraint = ReasoningConstraint::PoolPolicy;
                return Err(AdapterError::reasoning_unsupported());
            }
            // The scoped predecessor, not a global hint from an unrelated tool
            // call ID, determines where a native thread result may be sent.
            if thread_previous.is_none() {
                validate_continuation(&route)?;
                runtime.validate_key_upstream_protocol(key, &route, request, now_ms)?;
            }
            if client == WireApi::Responses && route.account_transport == AccountTransport::Siwc {
                (*siwc_compaction
                    .get_or_init(|| crate::protocol::reject_foreign_compaction(request)))?;
            }
            let projection = route.projection(runtime.reference_catalog_snapshot().as_deref());
            let adjusted = route.profile_request(request)?;
            let changed_features;
            let features = if matches!(adjusted, std::borrow::Cow::Owned(_)) {
                changed_features = requested_features(&adjusted, stream);
                &changed_features
            } else {
                &features
            };
            let request = adjusted.as_ref();
            let capability = &projection.capabilities;
            route
                .adapter
                .validate_model_controls(client, request, capability)?;
            let selected = tier_policy.validate_route(&route)?;
            if route.account_transport == AccountTransport::ExcelBasisPoints
                && let Some(error) =
                    basis_points_admission_error(request, tier_policy, selected, false)
            {
                return Err(error);
            }

            // Reference model capabilities and exact source-route evidence
            // constrain conversions. A raw /models listing alone is not
            // capability evidence. Native payloads still pass through.
            {
                if capability.temperature == Some(false)
                    && request
                        .pointer(match client {
                            WireApi::Gemini => "/generationConfig/temperature",
                            WireApi::GeminiInteractions => "/generation_config/temperature",
                            _ => "/temperature",
                        })
                        .is_some_and(|value| !value.is_null())
                {
                    return Err(AdapterError::parameter_unsupported_for("temperature"));
                }
                // Allowing parallel calls does not require the model to
                // produce them. The adapter owns representation of this
                // permission and enforcement of an explicit single-call limit.
                if client == WireApi::Messages
                    && route.adapter.is_passthrough()
                    && capability.interleaved_system == Some(false)
                    && request
                        .get("messages")
                        .and_then(Value::as_array)
                        .is_some_and(|messages| {
                            messages.iter().any(|message| message["role"] == "system")
                        })
                {
                    return Err(AdapterError::parameter_unsupported_for("messages[].role"));
                }
                if let Some(feature) = features
                    .iter()
                    .find(|&&feature| projection.is_unsupported(feature))
                {
                    return Err(AdapterError::parameter_unsupported_for(match feature {
                        ProtocolFeature::Streaming => "stream",
                        ProtocolFeature::FunctionTools => "tools",
                        ProtocolFeature::ToolChoice => "tool_choice",
                        ProtocolFeature::StructuredOutput => "response_format",
                        ProtocolFeature::Reasoning => "reasoning",
                        ProtocolFeature::Images => "input.image",
                        ProtocolFeature::OtherModalities => "input.media",
                        _ => "input",
                    }));
                }
                if let Some(mode) = codex_mode {
                    if !stream {
                        constraint = ReasoningConstraint::StreamingRequired;
                        return Err(AdapterError::reasoning_unsupported());
                    }
                    if !mode.allowed_on(
                        runtime,
                        &route,
                        capability,
                        reasoning_policy.as_deref(),
                        effort.as_deref(),
                    ) {
                        constraint = if reasoning_policy
                            .as_ref()
                            .is_some_and(|levels| !levels.iter().any(|e| e == "max"))
                        {
                            ReasoningConstraint::PoolPolicy
                        } else {
                            ReasoningConstraint::CodexRoute
                        };
                        if constraint == ReasoningConstraint::CodexRoute
                            && mode.diagnostic_level() == ReasoningLevel::Persistent
                            && runtime.siwc_clock_refused(&route)
                        {
                            return Err(AdapterError::persistent_clock_unavailable());
                        }
                        return Err(AdapterError::reasoning_unsupported());
                    }
                } else if effort.as_ref().is_some_and(|effort| {
                    let levels = &capability.reasoning_effort_levels;
                    !(effort == "none" && capability.reasoning == Some(false))
                        && !levels.is_empty()
                        && !levels
                            .iter()
                            .any(|level| level.eq_ignore_ascii_case(effort))
                }) {
                    constraint = ReasoningConstraint::ModelLevels;
                    return Err(AdapterError::reasoning_unsupported());
                }
            }

            // Native routes for these protocols do not inspect or rewrite the
            // request during preparation. Avoid cloning a large request for
            // every candidate; execution still prepares it after reservation.
            // Messages must validate its configured cache TTL before admission.
            if route.adapter.is_passthrough()
                && (client != WireApi::Messages || message_thread.is_some())
            {
                if route.account_transport == AccountTransport::Siwc {
                    (*siwc_request.get_or_init(|| {
                        crate::providers::chatgpt::validate_siwc_client_request(request)
                    }))?;
                }
                return route
                    .adapter
                    .validate(client, route.reasoning_mode)
                    .map(drop);
            }

            let continuation_state =
                runtime.load_adapter_continuation(&route, &key.id, request, now_ms)?;
            let mut candidate_request = request.clone();
            tier_policy.prepare_for_candidate(&mut candidate_request, selected, client);
            let prepared = route.adapter.prepare_request_with_capabilities(
                AdapterRequestContext {
                    client_wire_api: client,
                    request: &candidate_request,
                    model: &route.source_model,
                    stream,
                    reasoning_mode: route.reasoning_mode,
                    cache_write_ttl: route.cache_write_ttl,
                    previous: continuation_state,
                    response_scope: &route.candidate_id,
                    response_id_seed: "admission",
                },
                capability,
            )?;
            if route.account_transport == AccountTransport::Siwc {
                crate::providers::chatgpt::validate_siwc_client_request(prepared.upstream_body())?;
            }
            if route.account_transport == AccountTransport::ExcelBasisPoints
                && let Some(error) =
                    super::basis_points::output_format_error(prepared.upstream_body())
            {
                return Err(error);
            }
            Ok(())
        };
        match validate() {
            Err(mut error) => {
                excluded.insert(route.candidate_id);
                if error.code() == crate::error_codes::ADAPTER_REASONING_UNSUPPORTED {
                    error = error.with_reasoning_rejection(ReasoningRejection {
                        reason: constraint,
                        effort: *rejected_effort.get_or_init(|| {
                            explicit_reasoning_effort(request, client).map(ReasoningLevel::observed)
                        }),
                        codex_mode: codex_mode.map(|mode| mode.diagnostic_level()),
                    });
                }
                if error.code() != crate::error_codes::UPSTREAM_PROTOCOL_UNAVAILABLE
                    || last_error.is_none()
                {
                    last_error = Some(error);
                }
            }
            Ok(()) => {
                excluded.remove(&route.candidate_id);
                admitted.insert(route.candidate_id.clone(), route);
            }
        }
    }
    if message_thread.is_some() && !has_thread_route {
        last_error = Some(AdapterError::message_thread_unavailable(
            thread_previous.is_some(),
        ));
    }
    (excluded, admitted, last_error)
}

/// Reject an unsupported account endpoint before checking the request shape.
pub(super) fn basis_points_admission_error(
    request: &Value,
    tier_policy: &ServiceTierPolicy,
    selected_tier: DefaultServiceTier,
    rejected_endpoint: bool,
) -> Option<AdapterError> {
    if rejected_endpoint {
        return Some(AdapterError::parameter_unsupported_for("endpoint"));
    }
    if tier_policy.rejects_basis_points_client_speed()
        || selected_tier != DefaultServiceTier::Standard
    {
        return Some(AdapterError::parameter_unsupported_for("service_tier"));
    }
    super::basis_points::output_format_error(request)
}

fn requested_features(request: &Value, stream: bool) -> Vec<ProtocolFeature> {
    let mut requested_features = vec![ProtocolFeature::Text];
    if stream {
        requested_features.push(ProtocolFeature::Streaming);
    }
    if request
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty())
        || ["input", "messages", "contents"]
            .iter()
            .any(|field_name| request.get(field_name).is_some_and(has_tool))
    {
        requested_features.push(ProtocolFeature::FunctionTools);
    }
    let present =
        |field_value: Option<&Value>| field_value.is_some_and(|field_value| !field_value.is_null());
    if present(request.get("tool_choice"))
        || present(request.get("toolConfig"))
        || present(request.pointer("/generation_config/tool_choice"))
    {
        requested_features.push(ProtocolFeature::ToolChoice);
    }
    let structured_format = |value: &Value| {
        !value.is_null()
            && (value["type"] != "text"
                || value["mime_type"] == "application/json"
                || present(value.get("schema")))
    };
    let structured = |format: Option<&Value>| {
        format.is_some_and(|value| match value.as_array() {
            Some(formats) => formats.iter().any(structured_format),
            None => structured_format(value),
        })
    };
    if structured(request.get("response_format"))
        || structured(request.pointer("/text/format"))
        || structured(request.pointer("/output_config/format"))
        || request
            .pointer("/generationConfig/responseMimeType")
            .is_some_and(|response_mime_type| {
                !response_mime_type.is_null() && response_mime_type != "text/plain"
            })
        || request
            .pointer("/generationConfig/responseFormat/text")
            .is_some_and(|text| {
                text["mimeType"] == "APPLICATION_JSON" || present(text.get("schema"))
            })
    {
        requested_features.push(ProtocolFeature::StructuredOutput);
    }
    let active_effort = |value: Option<&Value>| {
        value.is_some_and(|value| {
            !value.is_null()
                && !value.as_str().is_some_and(|effort| {
                    crate::catalog::canonical_reasoning_level(effort) == "none"
                })
        })
    };
    if active_effort(request.pointer("/reasoning/effort"))
        || active_effort(request.get("reasoning_effort"))
        || active_effort(request.pointer("/generation_config/thinking_level"))
        || request
            .pointer("/generation_config/thinking_summaries")
            .and_then(Value::as_str)
            == Some("auto")
        || request.get("thinking").is_some_and(|thinking| {
            !thinking.is_null() && thinking.get("type").and_then(Value::as_str) != Some("disabled")
        })
        || request
            .pointer("/generationConfig/thinkingConfig")
            .is_some_and(|thinking| {
                !thinking.is_null()
                    && thinking.get("thinkingBudget").and_then(Value::as_u64) != Some(0)
            })
    {
        requested_features.push(ProtocolFeature::Reasoning);
    }
    let mut media = InputMedia::default();
    for field in ["input", "messages", "contents"] {
        if let Some(items) = request.get(field) {
            media.observe(items);
        }
    }
    if media.image {
        requested_features.push(ProtocolFeature::Images);
    }
    if media.other {
        requested_features.push(ProtocolFeature::OtherModalities);
    }
    requested_features
}

fn has_tool(request_value: &Value) -> bool {
    match request_value {
        Value::Array(request_items) => request_items.iter().any(has_tool),
        Value::Object(request_object) => {
            request_object.contains_key("tool_calls")
                || request_object.contains_key("functionCall")
                || request_object.contains_key("functionResponse")
                || request_object.get("role").and_then(Value::as_str) == Some("tool")
                || matches!(
                    request_object.get("type").and_then(Value::as_str),
                    Some(
                        "function_call"
                            | "function_call_output"
                            | "function_result"
                            | "tool_use"
                            | "tool_result"
                    )
                )
                || ["content", "parts"]
                    .iter()
                    .any(|field_name| request_object.get(*field_name).is_some_and(has_tool))
        }
        _ => false,
    }
}

#[derive(Default)]
struct InputMedia {
    image: bool,
    other: bool,
}

impl InputMedia {
    fn observe(&mut self, value: &Value) {
        if let Some(items) = value.as_array() {
            for item in items {
                self.observe(item);
            }
            return;
        }
        let Some(item) = value.as_object() else {
            return;
        };
        for field in ["inlineData", "fileData"] {
            if let Some(mime) = item
                .get(field)
                .and_then(|media| media.get("mimeType"))
                .and_then(Value::as_str)
            {
                self.image |= mime.starts_with("image/");
                self.other |= !mime.starts_with("image/");
            }
        }
        let kind = item.get("type").and_then(Value::as_str);
        match kind {
            Some("input_image" | "image_url" | "image") => self.image = true,
            Some(
                "input_file" | "file" | "document" | "input_audio" | "audio" | "input_video"
                | "video",
            ) => self.other = true,
            _ => (),
        }
        let result = match kind {
            Some("function_result") => item.get("result"),
            Some("function_call_output" | "custom_tool_call_output") => item.get("output"),
            _ => None,
        };
        // Arbitrary JSON returned by a function isn't a list of media parts.
        for parts in [
            item.get("content"),
            item.get("parts"),
            item.get("functionResponse").and_then(|v| v.get("parts")),
            result.filter(|parts| parts.is_array()),
        ]
        .into_iter()
        .flatten()
        {
            self.observe(parts);
        }
    }
}

#[cfg(test)]
mod tests {
    mod source_protocols;
    use super::*;
    use serde_json::json;

    #[test]
    fn gemini_temperature_obeys_model_capabilities_before_route_admission() {
        use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
        use crate::runtime::{GatewayRuntimeOptions, RuntimeLocalKey, RuntimeSource};
        use crate::{LocalGatewayKey, ProviderSource};

        for supported in [false, true] {
            let catalog = ModelMetadataCatalog::from_models_dev_json(
                &json!({"anthropic/temperature-test":{
                    "name":"Temperature Test","family":"claude","temperature":supported
                }})
                .to_string(),
            )
            .unwrap();
            let runtime = GatewayRuntime::from_pool(
                vec![RuntimeSource::unrestricted(ProviderSource {
                    id: "synthetic-source".into(),
                    name: "Synthetic source".into(),
                    base_url: "https://example.test/v1".into(),
                    api_key: "synthetic-upstream-key".into(),
                    proxy_url: None,
                    wire_api: WireApi::Messages,
                    models: vec!["temperature-test".into()],
                })],
                vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: "synthetic-key".into(),
                    secret: "synthetic-secret".into(),
                })],
                GatewayRuntimeOptions {
                    model_metadata_catalog: Some(ModelMetadataCatalogHandle::new(catalog)),
                    ..Default::default()
                },
                std::sync::Arc::new(|_| {}),
            )
            .unwrap();
            let key = runtime.authenticate_secret("synthetic-secret").unwrap();
            for temperature in [None, Some(Value::Null), Some(json!(0.3))] {
                let mut request =
                    json!({"contents":[{"role":"user","parts":[{"text":"Synthetic input"}]}]});
                if let Some(value) = &temperature {
                    request["generationConfig"] = json!({"temperature":value});
                }
                let tier_policy = ServiceTierPolicy::pool_owned(&request);
                let (excluded, admitted, error) = incompatible_routes(RouteCompatibility {
                    runtime: &runtime,
                    key: &key,
                    model: "temperature-test",
                    client: WireApi::Gemini,
                    request: &request,
                    dialog: None,
                    message_thread: None,
                    stream: false,
                    tier_policy: &tier_policy,
                    now_ms: 1,
                });
                let rejected = !supported && temperature.is_some_and(|value| !value.is_null());
                assert_eq!(admitted.len(), usize::from(!rejected));
                assert_eq!(excluded.len(), usize::from(rejected));
                assert_eq!(
                    error.and_then(AdapterError::parameter),
                    rejected.then_some("temperature")
                );
            }
        }
    }

    #[test]
    fn neutral_controls_do_not_require_unsupported_features() {
        for request in [
            json!({"reasoning":null,"tool_choice":null,"text":{"format":{"type":"text"}}}),
            json!({"reasoning":{},"response_format":{"type":"text"}}),
            json!({"generationConfig":{"responseMimeType":"text/plain","thinkingConfig":null}}),
            json!({"generationConfig":{"responseFormat":{"text":{"mimeType":"TEXT_PLAIN"}}}}),
            json!({"reasoning":{"effort":"none"}}),
            json!({"reasoning_effort":"NONE"}),
            json!({"thinking":{"type":"disabled"}}),
            json!({"generationConfig":{"thinkingConfig":{"thinkingBudget":0}}}),
        ] {
            assert_eq!(requested_features(&request, false), [ProtocolFeature::Text]);
        }
        let features = requested_features(
            &json!({
                "text":{"format":{"type":"json_schema","schema":{}}},
                "reasoning":{"effort":"high"}
            }),
            true,
        );
        assert!(features.contains(&ProtocolFeature::StructuredOutput));
        assert!(features.contains(&ProtocolFeature::Reasoning));
        assert!(features.contains(&ProtocolFeature::Streaming));
        assert_eq!(
            requested_features(
                &json!({"generationConfig":{"responseFormat":{"text":{"mimeType":"APPLICATION_JSON"}}}}),
                false,
            ),
            [ProtocolFeature::Text, ProtocolFeature::StructuredOutput]
        );
    }

    #[test]
    fn image_support_does_not_imply_document_or_audio_support() {
        for part in [
            json!({"type":"input_file"}),
            json!({"type":"input_audio"}),
            json!({"type":"document"}),
            json!({"inlineData":{"mimeType":"video/mp4"}}),
        ] {
            let request = json!({"input":[{"content":[{"type":"input_image"},part]}]});
            assert_eq!(
                requested_features(&request, false),
                [
                    ProtocolFeature::Text,
                    ProtocolFeature::Images,
                    ProtocolFeature::OtherModalities
                ]
            );
        }
    }

    #[test]
    fn tool_result_images_require_image_capability_without_scanning_json_objects() {
        for request in [
            json!({"input":[{"type":"function_call_output","output":[{"type":"input_image"}]}]}),
            json!({"input":[{"type":"function_result","result":[{"type":"image"}]}]}),
            json!({"contents":[{"parts":[{"functionResponse":{"parts":[
                {"inlineData":{"mimeType":"image/png"}}
            ]}}]}]}),
        ] {
            assert!(requested_features(&request, false).contains(&ProtocolFeature::Images));
        }
        let request = json!({"input":[{"type":"function_result","result":{"type":"image"}}]});
        assert!(!requested_features(&request, false).contains(&ProtocolFeature::Images));
    }

    #[test]
    fn basis_points_output_format_is_checked_before_admission() {
        let tier = ServiceTierPolicy::pool_owned(&json!({}));
        let check = |request: &Value| {
            basis_points_admission_error(request, &tier, DefaultServiceTier::Standard, false)
        };
        assert!(check(&json!({"text":{"format":{"type":"json_object"}}})).is_none());
        let mut request = json!({"text":{"format":{
            "type":"json_schema","name":"command_review","strict":false,
            "schema":{"type":"object","properties":{"approved":{"type":"boolean"}},
                "required":["approved"],"additionalProperties":false}
        }}});
        assert!(check(&request).is_none());
        request["relay_bps_output_validation"] = json!(false);
        assert_eq!(
            check(&request).and_then(|error| error.parameter()),
            Some("text.format")
        );
        request["relay_bps_output_validation"] = json!(true);
        assert!(check(&request).is_none());
        request["text"]["format"]["strict"] = json!(true);
        assert_eq!(
            check(&request).and_then(|error| error.parameter()),
            Some("text.format.strict")
        );
        assert!(check(&json!({"text":{"format":{"type":"text"}}})).is_none());
    }

    #[test]
    fn basis_points_checks_the_endpoint_before_speed_and_format() {
        let request = json!({
            "service_tier": "priority",
            "text": {"format": {"type": "unsupported"}}
        });
        let tier = ServiceTierPolicy::pool_owned(&request);
        assert_eq!(
            basis_points_admission_error(&request, &tier, DefaultServiceTier::Fast, true)
                .and_then(|error| error.parameter()),
            Some("endpoint")
        );
    }

    #[test]
    fn basis_points_rejects_unverified_speed_but_keeps_images_and_tool_bridge_eligible() {
        let implicit = ServiceTierPolicy::pool_owned(&json!({}));
        assert!(
            basis_points_admission_error(
                &json!({"input": "hello"}),
                &implicit,
                DefaultServiceTier::Standard,
                false,
            )
            .is_none()
        );
        for tier in ["auto", "default", "standard"] {
            let ordinary = ServiceTierPolicy::pool_owned(&json!({"service_tier": tier}));
            assert!(
                basis_points_admission_error(
                    &json!({"input": "hello"}),
                    &ordinary,
                    DefaultServiceTier::Standard,
                    false,
                )
                .is_none(),
                "{tier}"
            );
        }

        let explicit_speed = ServiceTierPolicy::pool_owned(&json!({"service_tier": "priority"}));
        assert_eq!(
            basis_points_admission_error(
                &json!({"input": "hello"}),
                &explicit_speed,
                DefaultServiceTier::Standard,
                false,
            )
            .and_then(|error| error.parameter()),
            Some("service_tier")
        );
        assert_eq!(
            basis_points_admission_error(
                &json!({"input": "hello"}),
                &implicit,
                DefaultServiceTier::Fast,
                false,
            )
            .and_then(|error| error.parameter()),
            Some("service_tier")
        );
        assert!(basis_points_admission_error(
            &json!({
                "input": [{"role": "user", "content": [{"type": "input_image", "image_url": "data:image/png;base64,AA=="}]}]
            }),
            &implicit,
            DefaultServiceTier::Standard,
            false,
        )
        .is_none());
        assert!(
            basis_points_admission_error(
                &json!({"tools": [{"type": "function", "name": "lookup"}]}),
                &implicit,
                DefaultServiceTier::Standard,
                false,
            )
            .is_none()
        );
    }
}
