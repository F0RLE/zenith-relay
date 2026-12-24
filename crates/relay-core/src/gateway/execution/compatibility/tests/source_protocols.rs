use super::super::*;
use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
use crate::{
    CacheWriteTtl, CapabilityOrigin, CapabilityStatus, GatewayRuntimeOptions, LocalGatewayKey,
    MessagesReasoningMode, ModelEndpointCapability, ProviderSource, RuntimeLocalKey, RuntimeSource,
    SourceAdapter,
};
use serde_json::json;
use std::sync::Arc;

fn source(declaration: Option<(CapabilityStatus, CapabilityOrigin)>) -> RuntimeSource {
    let mut source = RuntimeSource::unrestricted(ProviderSource {
        id: "synthetic-source".into(),
        name: "Synthetic source".into(),
        base_url: "https://api.zenithmarket.dev/v1".into(),
        api_key: "synthetic-upstream-key".into(),
        proxy_url: None,
        wire_api: WireApi::Responses,
        models: vec!["glm-test".into()],
    });
    if let Some((status, origin)) = declaration {
        source
            .protocol_config
            .capabilities
            .push(ModelEndpointCapability {
                model_id: "glm-test".into(),
                upstream_wire_api: WireApi::Responses,
                status,
                origin,
                checked_at_ms: 1,
                features: BTreeMap::new(),
                reasoning_efforts: Vec::new(),
                token_limits: Default::default(),
                service_tiers: None,
            });
    }
    source
}

fn runtime(declaration: Option<(CapabilityStatus, CapabilityOrigin)>) -> GatewayRuntime {
    runtime_with_source(source(declaration))
}

fn dual_protocol_source() -> RuntimeSource {
    let mut source = source(Some((
        CapabilityStatus::Declared,
        CapabilityOrigin::Catalog,
    )));
    let mut chat = source.protocol_config.capabilities[0].clone();
    chat.upstream_wire_api = WireApi::ChatCompletions;
    source.protocol_config.capabilities.push(chat);
    source
}

#[test]
fn relay_fast_autoroutes_requests_with_schemas_that_interactions_cannot_preserve() {
    let model = "gemini-test";
    let mut relay_fast = source(None);
    relay_fast.source.base_url = "https://relay.fast/v1".into();
    relay_fast.source.models = vec![model.into()];
    let mut interactions = relay_fast.clone();
    interactions.source.id = "interactions-source".into();
    interactions.source.base_url = "https://api.example.test/v1beta/interactions".into();
    let runtime = runtime_with_sources(
        vec![interactions, relay_fast],
        r#"{"google/gemini-test":{"name":"Synthetic Gemini","family":"gemini"}}"#,
    );
    let request = json!({
        "input":"Test",
        "tools":[{"type":"function","name":"lookup","parameters":{
            "type":"object","properties":{"label":{"type":"string","maxLength":24}}
        }}]
    });
    let tier_policy = ServiceTierPolicy::pool_owned(&request);
    for (policy, upstream, path) in [
        (
            crate::UpstreamProtocolPolicy::Auto,
            WireApi::Gemini,
            "/v1beta/models/gemini-test:streamGenerateContent",
        ),
        (
            crate::UpstreamProtocolPolicy::ChatCompletions,
            WireApi::ChatCompletions,
            "/v1/chat/completions",
        ),
    ] {
        assert!(runtime.set_key_upstream_protocol("synthetic-key", policy));
        let key = runtime.authenticate_secret("synthetic-secret").unwrap();
        let (excluded, admitted, error) = incompatible_routes(RouteCompatibility {
            runtime: &runtime,
            key: &key,
            model,
            client: WireApi::Responses,
            request: &request,
            dialog: None,
            message_thread: None,
            stream: true,
            tier_policy: &tier_policy,
            now_ms: 2,
        });
        if policy == crate::UpstreamProtocolPolicy::Auto {
            assert!(excluded.contains("interactions-source"));
            assert_eq!(
                error.and_then(AdapterError::parameter),
                Some("tools[].parameters")
            );
        }
        assert_eq!(admitted.len(), 1);
        let route = &admitted["synthetic-source"];
        assert_eq!(
            route
                .adapter
                .upstream_protocol(WireApi::Responses)
                .wire_api(),
            upstream
        );
        assert_eq!(route.upstream_url.path(), path);
    }
}

fn runtime_with_source(source: RuntimeSource) -> GatewayRuntime {
    runtime_with_sources(
        vec![source],
        r#"{"zhipuai/glm-test":{"name":"Synthetic model","family":"glm","reasoning":false}}"#,
    )
}

#[test]
fn application_protocol_selects_the_exact_upstream_before_rotation() {
    let runtime = runtime_with_source(dual_protocol_source());
    let request = json!({"input":"Synthetic"});
    assert!(runtime.set_key_upstream_protocol(
        "synthetic-key",
        crate::UpstreamProtocolPolicy::ChatCompletions
    ));
    let routes = admitted(&runtime, &request, false);
    assert_eq!(routes.len(), 1);
    assert!(routes.iter().all(|route| {
        route
            .adapter
            .upstream_protocol(route.client_wire_api)
            .wire_api()
            == WireApi::ChatCompletions
    }));
    assert!(
        runtime.set_key_upstream_protocol("synthetic-key", crate::UpstreamProtocolPolicy::Messages)
    );
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let policy = ServiceTierPolicy::pool_owned(&request);
    let (excluded, routes, error) = incompatible_routes(RouteCompatibility {
        runtime: &runtime,
        key: &key,
        model: "glm-test",
        client: WireApi::Responses,
        request: &request,
        dialog: None,
        message_thread: None,
        stream: false,
        tier_policy: &policy,
        now_ms: 2,
    });
    assert!(routes.is_empty());
    assert_eq!(excluded.len(), 1);
    assert_eq!(
        error.unwrap().code(),
        crate::error_codes::UPSTREAM_PROTOCOL_UNAVAILABLE
    );
    assert!(
        runtime
            .visible_models_for_secret("synthetic-secret", &[WireApi::Responses], 2)
            .is_empty()
    );
    assert!(
        runtime.set_key_upstream_protocol("synthetic-key", crate::UpstreamProtocolPolicy::Auto)
    );
    assert_eq!(admitted(&runtime, &request, false).len(), 1);
}

#[test]
fn application_protocol_updates_do_not_rewrite_an_authenticated_request() {
    let runtime = runtime_with_source(dual_protocol_source());
    let active = runtime.authenticate_secret("synthetic-secret").unwrap();
    assert!(
        runtime.set_key_upstream_protocol("synthetic-key", crate::UpstreamProtocolPolicy::Messages)
    );
    assert_eq!(
        active.upstream_protocol,
        crate::UpstreamProtocolPolicy::Auto
    );
    let next = runtime.authenticate_secret("synthetic-secret").unwrap();
    assert_eq!(
        next.upstream_protocol,
        crate::UpstreamProtocolPolicy::Messages
    );
    assert!(
        !runtime.set_key_upstream_protocol("missing-key", crate::UpstreamProtocolPolicy::Messages)
    );
}

#[test]
fn application_protocol_preserves_retained_continuations_but_not_new_requests() {
    let runtime = runtime_with_source(dual_protocol_source());
    let first = admitted(&runtime, &json!({"input":"Synthetic"}), false).remove(0);
    runtime.bind_response_route_affinity(Some("resp_synthetic_owned"), &first, 1);
    runtime.set_key_upstream_protocol(
        "synthetic-key",
        crate::UpstreamProtocolPolicy::ChatCompletions,
    );
    let continued = admitted(
        &runtime,
        &json!({
            "previous_response_id":"resp_synthetic_owned", "input":"Continue synthetic conversation"
        }),
        false,
    );
    assert_eq!(continued.len(), 1);
    assert_eq!(continued[0].adapter, first.adapter);
    assert_eq!(continued[0].candidate_id, first.candidate_id);
    let fresh = admitted(
        &runtime,
        &json!({"input":"New synthetic conversation"}),
        false,
    );
    assert_eq!(fresh.len(), 1);
    assert_eq!(
        fresh[0]
            .adapter
            .upstream_protocol(WireApi::Responses)
            .wire_api(),
        WireApi::ChatCompletions
    );
}

#[test]
fn application_protocol_is_scoped_to_the_authenticated_key() {
    let runtime = runtime_with_sources_and_keys(
        vec![dual_protocol_source()],
        r#"{"zhipuai/glm-test":{"name":"Synthetic model","family":"glm","reasoning":false}}"#,
        ["first-app", "second-app"]
            .into_iter()
            .map(|id| {
                RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: id.into(),
                    secret: format!("synthetic-{id}"),
                })
            })
            .collect(),
    );
    runtime.set_key_upstream_protocol("first-app", crate::UpstreamProtocolPolicy::Messages);
    assert!(
        runtime
            .visible_models_for_secret("synthetic-first-app", &[WireApi::Responses], 2)
            .is_empty()
    );
    assert_eq!(
        runtime.visible_models_for_secret("synthetic-second-app", &[WireApi::Responses], 2),
        vec!["glm-test"]
    );
    let other = runtime.authenticate_secret("synthetic-second-app").unwrap();
    assert_eq!(other.upstream_protocol, crate::UpstreamProtocolPolicy::Auto);
}

#[test]
fn application_protocol_resolves_only_retained_hidden_models_and_keeps_revocations() {
    let runtime = runtime(Some((
        CapabilityStatus::Declared,
        CapabilityOrigin::Catalog,
    )));
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let route = runtime
        .configured_executor_routes(&key, "glm-test", &[WireApi::Responses], false)
        .remove(0);
    runtime.bind_response_route_affinity(Some("resp_synthetic_owned"), &route, 1);
    runtime.set_key_upstream_protocol("synthetic-key", crate::UpstreamProtocolPolicy::Messages);
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    assert!(
        runtime
            .resolve_visible_model(&key, "glm-test", &[WireApi::Responses], 2)
            .is_none()
    );
    let retained =
        json!({"previous_response_id":"resp_synthetic_owned","input":"Synthetic continuation"});
    assert_eq!(
        runtime
            .resolve_retained_continuation_model(
                &key,
                "glm-test",
                &[WireApi::Responses],
                &retained,
                2,
            )
            .as_deref(),
        Some("glm-test")
    );
    for request in [
        json!({"input":"New conversation"}),
        json!({"previous_response_id":"resp_unknown","input":"Synthetic input"}),
        json!({"input":[
            {"type":"function_call_output","call_id":"call_orphan","output":"Synthetic result"}
        ]}),
    ] {
        assert!(
            runtime
                .resolve_retained_continuation_model(
                    &key,
                    "glm-test",
                    &[WireApi::Responses],
                    &request,
                    2,
                )
                .is_none()
        );
    }
    assert!(
        runtime
            .resolve_retained_continuation_model(
                &key,
                "unknown-model",
                &[WireApi::Responses],
                &retained,
                2,
            )
            .is_none()
    );
    runtime.set_hidden_models(vec!["glm-test".into()]);
    assert!(
        runtime
            .resolve_retained_continuation_model(
                &key,
                "glm-test",
                &[WireApi::Responses],
                &retained,
                2,
            )
            .is_none()
    );
    runtime.set_hidden_models(Vec::new());
    assert!(runtime.update_key_scope(
        "synthetic-key",
        crate::CandidateScope {
            source_ids: Some(Default::default()),
            ..Default::default()
        },
    ));
    assert!(
        runtime
            .resolve_retained_continuation_model(
                &key,
                "glm-test",
                &[WireApi::Responses],
                &retained,
                2,
            )
            .is_none()
    );
}

fn runtime_with_sources(sources: Vec<RuntimeSource>, metadata: &str) -> GatewayRuntime {
    runtime_with_sources_and_keys(
        sources,
        metadata,
        vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
            id: "synthetic-key".into(),
            secret: "synthetic-secret".into(),
        })],
    )
}

fn runtime_with_sources_and_keys(
    sources: Vec<RuntimeSource>,
    metadata: &str,
    keys: Vec<RuntimeLocalKey>,
) -> GatewayRuntime {
    let catalog = ModelMetadataCatalog::from_models_dev_json(metadata).unwrap();
    GatewayRuntime::from_pool(
        sources,
        keys,
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(ModelMetadataCatalogHandle::new(catalog)),
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[test]
fn codex_ultra_override_needs_both_the_fixed_effort_and_max_permission() {
    let model = "gpt-6.2-astra";
    let mut endpoint = source(None);
    endpoint.source.base_url = "https://example.invalid/v1/responses".into();
    endpoint.source.models = vec![model.into()];
    let runtime = runtime_with_sources(
        vec![endpoint],
        r#"{"gpt-6.2-astra":{"tool_call":true,"reasoning_effort_levels":["xhigh","max"]}}"#,
    );
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let accepts = |request: &Value| {
        let (_, routes, error) = incompatible_routes(RouteCompatibility {
            runtime: &runtime,
            key: &key,
            model,
            client: WireApi::Responses,
            request,
            dialog: None,
            message_thread: None,
            stream: true,
            tier_policy: &ServiceTierPolicy::pool_owned(request),
            now_ms: 2,
        });
        if routes.is_empty() {
            use crate::usage::ReasoningLevel;
            let detail = error.unwrap().reasoning_rejection().unwrap();
            let ultra = codex_turn_mode(request).is_some();
            assert_eq!(detail.codex_mode, ultra.then_some(ReasoningLevel::Ultra));
            assert_eq!(
                detail.effort,
                Some(ReasoningLevel::observed(
                    request["reasoning"]["effort"].as_str().unwrap()
                ))
            );
        }
        !routes.is_empty()
    };
    let mut request = json!({
        "model":model,"input":"Test","reasoning":{"effort":"xhigh"},
        "tools":[{"type":"namespace","name":"collaboration","tools":[
            {"type":"function","name":"spawn_agent"},{"type":"function","name":"wait_agent"}
        ]}],
        "client_metadata":{"x-codex-turn-metadata":r#"{"reasoning_effort":"ultra"}"#}
    });
    assert!(!accepts(&request));
    runtime.set_official_codex_ultra_models(BTreeMap::from([(
        model.to_owned(),
        json!({"slug":model,"supported_reasoning_levels":[{"effort":"ultra"}],
            "multi_agent_version":"v2","multi_agent_reasoning_effort":"xhigh"}),
    )]));
    for (levels, fixed, ultra) in [
        (&["xhigh"][..], true, false),
        (&["max"][..], false, false),
        (&["xhigh", "max"][..], true, true),
    ] {
        runtime
            .set_model_reasoning_allowed_levels(BTreeMap::from([(
                "group:openai".into(),
                levels.iter().copied().map(str::to_owned).collect(),
            )]))
            .unwrap();
        for (marker, expected) in [("xhigh", fixed), ("ultra", ultra)] {
            request["client_metadata"] = json!({
                "x-codex-turn-metadata": json!({"reasoning_effort":marker}).to_string()
            });
            assert_eq!(accepts(&request), expected, "{levels:?} {marker}");
        }
    }
    request["reasoning"]["effort"] = json!("max");
    assert!(
        !accepts(&request),
        "Ultra must use this card's XHigh override"
    );
}

#[test]
fn source_output_limits_filter_only_the_owning_route_before_execution() {
    let mut small = source(Some((
        CapabilityStatus::Declared,
        CapabilityOrigin::Catalog,
    )));
    small.protocol_config.capabilities[0].token_limits = crate::ModelTokenLimits {
        context: Some(1000),
        input: Some(900),
        output: Some(100),
    };
    let mut large = small.clone();
    large.source.id = "large-source".into();
    large.protocol_config.capabilities[0].token_limits = crate::ModelTokenLimits {
        context: Some(2000),
        input: Some(1800),
        output: Some(200),
    };
    let runtime = runtime_with_sources(
        vec![small, large],
        r#"{"zhipuai/glm-test":{"name":"Synthetic model","family":"glm","reasoning":false}}"#,
    );
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let reference = runtime.reference_catalog_snapshot();
    let projected = runtime
        .client_catalog_routes(
            &key,
            "glm-test",
            WireApi::Responses,
            false,
            reference.as_deref(),
        )
        .map(|route| {
            (
                route.executor.candidate_id,
                route.projection.capabilities.token_limits(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        projected["synthetic-source"],
        crate::ModelTokenLimits {
            context: Some(1000),
            input: Some(900),
            output: Some(100),
        }
    );
    assert_eq!(projected["large-source"].output, Some(200));
    assert_eq!(runtime.model_capabilities("glm-test").output_limit, None);
    for stream in [false, true] {
        let request = json!({"model":"glm-test", "input":"Synthetic", "max_output_tokens":150});
        let original = request.clone();
        let policy = ServiceTierPolicy::pool_owned(&request);
        let (excluded, routes, _) = incompatible_routes(RouteCompatibility {
            runtime: &runtime,
            key: &key,
            model: "glm-test",
            client: WireApi::Responses,
            request: &request,
            dialog: None,
            message_thread: None,
            stream,
            tier_policy: &policy,
            now_ms: 2,
        });
        assert_eq!(routes.len(), 1);
        assert_eq!(excluded.len(), 1);
        assert_eq!(routes.values().next().unwrap().candidate_id, "large-source");
        assert_eq!(request, original);
    }
}

#[test]
fn reasoning_conflicts_reject_controls_but_preserve_native_provider_defaults() {
    let mut source = source(Some((
        CapabilityStatus::Declared,
        CapabilityOrigin::Catalog,
    )));
    source.protocol_config.capabilities[0].reasoning_efforts = vec!["high".into()];
    let runtime = runtime_with_sources(
        vec![source],
        r#"{"zhipuai/glm-test":{"name":"Synthetic model","family":"glm","reasoning":true,"reasoning_effort_levels":["low"]}}"#,
    );
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    for effort in ["none", "low", "high"] {
        let request = json!({"input":"Synthetic", "reasoning":{"effort":effort}});
        let policy = ServiceTierPolicy::pool_owned(&request);
        let (excluded, routes, error) = incompatible_routes(RouteCompatibility {
            runtime: &runtime,
            key: &key,
            model: "glm-test",
            client: WireApi::Responses,
            request: &request,
            dialog: None,
            message_thread: None,
            stream: false,
            tier_policy: &policy,
            now_ms: 2,
        });
        assert!(routes.is_empty());
        assert!(!excluded.is_empty());
        assert_eq!(error.unwrap().code(), "adapter_metadata_conflict");
    }
    assert_eq!(
        admitted(&runtime, &json!({"input":"Synthetic"}), false).len(),
        1
    );
    assert!(
        runtime
            .client_reasoning_levels(&key, "glm-test", WireApi::Responses, false)
            .is_empty()
    );
}

#[test]
fn native_and_converted_output_limits_preserve_request_values() {
    let capabilities = crate::model_metadata::ModelCapabilities {
        output_limit: Some(100),
        ..Default::default()
    };
    for (wire, mut request, parameter) in [
        (
            WireApi::Responses,
            json!({"input":"Synthetic", "max_output_tokens":100}),
            "max_output_tokens",
        ),
        (
            WireApi::ChatCompletions,
            json!({"max_completion_tokens":100}),
            "max_completion_tokens",
        ),
        (
            WireApi::ChatCompletions,
            json!({"max_tokens":100}),
            "max_tokens",
        ),
        (WireApi::Messages, json!({"max_tokens":100}), "max_tokens"),
        (
            WireApi::Gemini,
            json!({"generationConfig":{"maxOutputTokens":100}}),
            "generationConfig.maxOutputTokens",
        ),
    ] {
        SourceAdapter::Native
            .validate_model_controls(wire, &request, &capabilities)
            .unwrap();
        if wire == WireApi::Gemini {
            request["generationConfig"]["maxOutputTokens"] = json!(101);
        } else {
            request[parameter] = json!(101);
        }
        let original = request.clone();
        let error = SourceAdapter::Native
            .validate_model_controls(wire, &request, &capabilities)
            .unwrap_err();
        assert_eq!(error.parameter(), Some(parameter));
        assert_eq!(request, original);
        SourceAdapter::Native
            .validate_model_controls(wire, &request, &Default::default())
            .unwrap();
    }
    for upstream in [
        WireApi::Responses,
        WireApi::ChatCompletions,
        WireApi::Messages,
        WireApi::Gemini,
    ] {
        let adapter = SourceAdapter::between(WireApi::Responses, upstream).unwrap();
        for stream in [false, true] {
            for maximum in [100, 101] {
                let request = json!({"input":"Synthetic", "max_output_tokens":maximum});
                let prepared = adapter.prepare_request_with_capabilities(
                    AdapterRequestContext {
                        client_wire_api: WireApi::Responses,
                        request: &request,
                        model: "synthetic-model",
                        stream,
                        reasoning_mode: MessagesReasoningMode::Disabled,
                        cache_write_ttl: CacheWriteTtl::Provider,
                        previous: None,
                        response_scope: "synthetic",
                        response_id_seed: "synthetic",
                    },
                    &capabilities,
                );
                assert_eq!(
                    prepared.is_ok(),
                    maximum == 100,
                    "{upstream:?}: {prepared:?}"
                );
            }
        }
    }
}

fn admitted(runtime: &GatewayRuntime, request: &Value, stream: bool) -> Vec<ExecutorRoute> {
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let tier_policy = ServiceTierPolicy::pool_owned(request);
    let (excluded, admitted, error) = incompatible_routes(RouteCompatibility {
        runtime,
        key: &key,
        model: "glm-test",
        client: WireApi::Responses,
        request,
        dialog: None,
        message_thread: None,
        stream,
        tier_policy: &tier_policy,
        now_ms: 2,
    });
    assert!(excluded.is_empty() || admitted.is_empty(), "{error:?}");
    admitted.into_values().collect()
}

#[test]
fn http_tier_preparation_validates_before_mutating_the_attempt() {
    for supported in [false, true] {
        let mut source = source(Some((CapabilityStatus::Declared, CapabilityOrigin::Manual)));
        source.protocol_config.capabilities[0].service_tiers = Some(vec![if supported {
            DefaultServiceTier::Fast
        } else {
            DefaultServiceTier::Standard
        }]);
        let runtime = runtime_with_source(source);
        let mut request = json!({"input":"Synthetic"});
        let mut route = admitted(&runtime, &request, false).pop().unwrap();
        let policy = ServiceTierPolicy::pool_owned(&json!({"service_tier":"priority"}));

        let result = policy.prepare_route(&mut request, &mut route);

        if supported {
            assert_eq!(result.unwrap(), DefaultServiceTier::Fast);
            assert_eq!(request["service_tier"], "priority");
            assert_eq!(route.service_tier, DefaultServiceTier::Fast);
        } else {
            assert_eq!(result.unwrap_err().parameter(), Some("service_tier"));
            assert!(request.get("service_tier").is_none());
            assert_eq!(route.service_tier, DefaultServiceTier::Standard);
        }
    }
}

#[test]
fn hosted_search_uses_exact_declared_native_endpoint_without_losing_controls() {
    for origin in [CapabilityOrigin::Catalog, CapabilityOrigin::Manual] {
        let runtime = runtime(Some((CapabilityStatus::Declared, origin)));
        for stream in [false, true] {
            let request = json!({
                "model":"glm-test", "input":"Synthetic search", "stream":stream,
                "tools":[{"type":"web_search","external_web_access":false,
                    "filters":{"allowed_domains":["example.invalid"]}}],
                "tool_choice":{"type":"web_search"},
                "include":["web_search_call.action.sources"]
            });
            let routes = admitted(&runtime, &request, stream);
            assert_eq!(routes.len(), 1);
            let route = &routes[0];
            assert_eq!(route.adapter, SourceAdapter::Native);
            assert!(route.upstream_url.path().ends_with("/responses"));
            let prepared = route
                .adapter
                .prepare_request(AdapterRequestContext {
                    client_wire_api: WireApi::Responses,
                    request: &request,
                    model: "glm-test",
                    stream,
                    reasoning_mode: MessagesReasoningMode::Disabled,
                    cache_write_ttl: CacheWriteTtl::Provider,
                    previous: None,
                    response_scope: "synthetic-source",
                    response_id_seed: "synthetic-response",
                })
                .unwrap();
            assert_eq!(prepared.upstream_body(), &request);
        }
        let routes = admitted(&runtime, &json!({"input":"Synthetic text"}), false);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].adapter, SourceAdapter::Native);
    }
}

#[test]
fn host_profile_unknown_negative_and_probe_evidence_cannot_invent_native_search() {
    for declaration in [
        None,
        Some((CapabilityStatus::Unsupported, CapabilityOrigin::Catalog)),
        Some((CapabilityStatus::Unknown, CapabilityOrigin::Catalog)),
        Some((
            CapabilityStatus::Confirmed,
            CapabilityOrigin::GenerationProbe,
        )),
    ] {
        let runtime = runtime(declaration);
        for stream in [false, true] {
            assert!(
                admitted(
                    &runtime,
                    &json!({
                        "input":"Synthetic search", "tools":[{"type":"web_search"}]
                    }),
                    stream
                )
                .is_empty()
            );
        }
    }
}

#[test]
fn source_protocol_changes_cannot_steal_a_bound_conversation() {
    let runtime = runtime_with_source(dual_protocol_source());
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let routes = runtime.configured_executor_routes(&key, "glm-test", &[WireApi::Responses], false);
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].adapter, SourceAdapter::Native);
    let first = &routes[1];
    assert_eq!(first.adapter, SourceAdapter::ResponsesToChatCompletions);
    runtime.bind_response_route_affinity(Some("resp_synthetic"), first, 2);
    let continuation = json!({"previous_response_id":"resp_synthetic",
        "input":"Synthetic search", "tools":[{"type":"web_search"}]});
    assert!(admitted(&runtime, &continuation, false).is_empty());
}

#[test]
fn exact_source_protocol_works_without_the_manufacturer_endpoint() {
    let mut source = source(Some((
        CapabilityStatus::Declared,
        CapabilityOrigin::Catalog,
    )));
    source
        .protocol_config
        .capabilities
        .push(ModelEndpointCapability {
            model_id: "glm-test".into(),
            upstream_wire_api: WireApi::ChatCompletions,
            status: CapabilityStatus::Unsupported,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        });
    let runtime = runtime_with_source(source);
    for stream in [false, true] {
        let routes = admitted(
            &runtime,
            &json!({"input":"Synthetic search",
            "tools":[{"type":"web_search"}]}),
            stream,
        );
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].adapter, SourceAdapter::Native);
    }
}

#[test]
fn configured_endpoint_pins_and_native_continuation_remain_authoritative() {
    for pinned in [WireApi::ChatCompletions, WireApi::Responses] {
        let mut source = source(Some((
            CapabilityStatus::Declared,
            CapabilityOrigin::Catalog,
        )));
        source.protocol_config.endpoint_hint = Some(pinned);
        let runtime = runtime_with_source(source);
        let request = json!({"input":"Synthetic search","tools":[{"type":"web_search"}]});
        let routes = admitted(&runtime, &request, false);
        if pinned == WireApi::ChatCompletions {
            assert!(routes.is_empty());
        } else {
            assert_eq!(routes.len(), 1);
            assert_eq!(routes[0].adapter, SourceAdapter::Native);
            runtime.bind_response_route_affinity(Some("resp_native"), &routes[0], 2);
            let next = admitted(
                &runtime,
                &json!({
                    "previous_response_id":"resp_native", "input":"Synthetic continuation"
                }),
                false,
            );
            assert_eq!(next.len(), 1);
            assert_eq!(next[0].adapter, SourceAdapter::Native);
        }
    }
}

#[test]
fn each_declared_client_protocol_uses_native_before_conversion() {
    let runtime = runtime_with_source(dual_protocol_source());
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    for client in [WireApi::Responses, WireApi::ChatCompletions] {
        let routes = runtime.configured_executor_routes(&key, "glm-test", &[client], false);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].adapter, SourceAdapter::Native);
        assert_eq!(routes[0].client_wire_api, client);
    }
    let routes = runtime.configured_executor_routes(&key, "glm-test", &[WireApi::Messages], false);
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].adapter, SourceAdapter::MessagesToChatCompletions);
}

#[test]
fn application_protocol_auto_prefers_passthrough_only_for_compatible_requests() {
    let mut source = dual_protocol_source();
    source.protocol_config.capabilities[0].features.insert(
        ProtocolFeature::FunctionTools,
        CapabilityStatus::Unsupported,
    );
    let runtime = runtime_with_source(source);
    for stream in [false, true] {
        let text = admitted(&runtime, &json!({"input":"Synthetic text"}), stream);
        assert_eq!(text.len(), 1);
        assert_eq!(text[0].adapter, SourceAdapter::Native);
        let tool = admitted(
            &runtime,
            &json!({
                "input":"Synthetic tool request",
                "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"},"strict":false}]
            }),
            stream,
        );
        assert_eq!(tool.len(), 1);
        assert_eq!(tool[0].adapter, SourceAdapter::ResponsesToChatCompletions);
    }
}

#[test]
fn converted_full_history_keeps_its_original_endpoint_after_native_is_declared() {
    let runtime = runtime_with_source(dual_protocol_source());
    let key = runtime.authenticate_secret("synthetic-secret").unwrap();
    let routes = runtime.configured_executor_routes(&key, "glm-test", &[WireApi::Responses], false);
    let original = &routes[1];
    let request = json!({"input":[{"role":"user","content":"Synthetic question"}],
        "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"},"strict":false}]});
    let prepared = original
        .adapter
        .prepare_request_with_capabilities(
            AdapterRequestContext {
                client_wire_api: WireApi::Responses,
                request: &request,
                model: "glm-test",
                stream: false,
                reasoning_mode: original.reasoning_mode,
                cache_write_ttl: original.cache_write_ttl,
                previous: None,
                response_scope: "synthetic-source",
                response_id_seed: "synthetic-response",
            },
            &crate::model_metadata::ModelCapabilities {
                reasoning: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let response = prepared
        .translate_response_bytes(
            &serde_json::to_vec(&json!({
                "id":"chat_synthetic","choices":[{"index":0,"message":{"role":"assistant",
                "content":null,"tool_calls":[{"id":"call_synthetic","type":"function",
                "function":{"name":"lookup","arguments":"{}"}}]},"finish_reason":"tool_calls"}]
            }))
            .unwrap(),
        )
        .unwrap()
        .unwrap();
    runtime.save_adapter_response_for_route(
        "synthetic-key",
        original,
        response.translated_response(),
        2,
    );
    let mut input = request["input"].as_array().unwrap().clone();
    input.extend(
        response.response_body()["output"]
            .as_array()
            .unwrap()
            .clone(),
    );
    input.push(json!({"type":"function_call_output","call_id":"call_synthetic","output":"Synthetic result"}));
    let resumed = json!({"input":input,"tools":request["tools"]});
    runtime
        .load_adapter_continuation(original, "synthetic-key", &resumed, 2)
        .expect("the retained full-history checkpoint must stay available")
        .expect("the original checkpoint must be restored");
    let next = admitted(&runtime, &resumed, false);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].adapter, SourceAdapter::ResponsesToChatCompletions);
    let mut incompatible = resumed;
    incompatible["tools"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"web_search"}));
    assert!(admitted(&runtime, &incompatible, false).is_empty());
}
