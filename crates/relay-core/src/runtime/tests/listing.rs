use super::*;

#[test]
fn oauth_streaming_catalog_projects_interactions_to_responses() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let client = WireApi::GeminiInteractions;
    let reference = runtime.reference_catalog_snapshot();
    let mut routes =
        runtime.client_catalog_routes(&key, "gpt-test", client, true, reference.as_deref());
    let route = routes.next().unwrap().executor;
    assert!(routes.next().is_none());
    assert_eq!(route.account_id.as_deref(), Some("account-1"));
    assert_eq!(route.adapter, crate::SourceAdapter::InteractionsToResponses);
    assert_eq!(
        route.adapter.upstream_protocol(client).wire_api(),
        WireApi::Responses
    );
}

#[test]
fn streaming_profile_catalog_keeps_only_routes_for_the_authenticated_key() {
    use crate::protocol::{ClientWireApi, ModelProtocolRoute, ModelSummary};
    use serde_json::json;

    let runtime = GatewayRuntime::build(
        vec![
            RuntimeSource::unrestricted(source("native", "upstream-a", &["profile-model"])),
            RuntimeSource::unrestricted(ProviderSource {
                wire_api: WireApi::Messages,
                ..source("messages", "upstream-b", &["profile-model"])
            }),
            RuntimeSource::unrestricted(source("outside", "upstream-c", &["outside-model"])),
        ],
        Vec::new(),
        vec![
            RuntimeMixedLocalKey {
                source_ids: Some(vec!["native".into(), "messages".into()]),
                wire_apis: Some(vec![ClientWireApi::Responses]),
                ..RuntimeLocalKey::unrestricted(key("profile", "synthetic-profile-key")).into()
            },
            RuntimeLocalKey {
                enabled: false,
                ..RuntimeLocalKey::unrestricted(key("disabled", "synthetic-disabled-key"))
            }
            .into(),
        ],
        None,
        ReachabilityRequirement::RequireReachable,
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    assert!(runtime.set_key_upstream_protocol("profile", UpstreamProtocolPolicy::Responses));
    assert!(runtime.update_candidate_availability(
        "native",
        true,
        CandidateHealth::Healthy,
        CandidateQuota::Exhausted,
    ));
    let route = |client_wire_api, upstream_wire_api| ModelProtocolRoute {
        client_wire_api,
        upstream_wire_api,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
    };
    let native = route(WireApi::Responses, WireApi::Responses);
    let prepared: Vec<ModelSummary> = serde_json::from_value(json!([
        {"id":"profile-model","enabled":true,"memberCount":2,"protocolRoutes":[
            native.clone(),
            route(WireApi::Responses, WireApi::Messages),
            route(WireApi::Messages, WireApi::Responses)
        ]},
        {"id":"outside-model","enabled":true,"memberCount":1,"protocolRoutes":[native.clone()]},
        {"id":"missing-model","enabled":true,"memberCount":1,"protocolRoutes":[native.clone()]}
    ]))
    .unwrap();
    let mut catalog = prepared.clone();
    assert!(runtime.retain_streaming_profile_models(
        "profile",
        "synthetic-profile-key",
        &mut catalog
    ));
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, "profile-model");
    assert_eq!(catalog[0].protocol_routes, [native]);

    for (id, secret) in [
        ("disabled", "synthetic-disabled-key"),
        ("profile", "synthetic-missing-key"),
        ("other-profile", "synthetic-profile-key"),
    ] {
        let mut catalog = prepared.clone();
        assert!(!runtime.retain_streaming_profile_models(id, secret, &mut catalog));
        assert!(catalog.is_empty());
    }

    assert!(runtime.set_key_upstream_protocol("profile", UpstreamProtocolPolicy::Gemini));
    let mut catalog = prepared;
    assert!(runtime.retain_streaming_profile_models(
        "profile",
        "synthetic-profile-key",
        &mut catalog
    ));
    assert!(catalog.is_empty());
}

#[tokio::test]
async fn cached_catalog_is_fenced_by_credential_plan_and_inventory_revisions() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let revision = usage_revision(&runtime);
    let context = runtime.codex_model_manifest_context("account-1").unwrap();
    let manifest = serde_json::json!({"models":[{"slug":"gpt-test", "context_window":128_000}]});
    assert!(runtime.remember_authorized_codex_model_manifest(
        "account-1",
        manifest.clone(),
        AuthorizationIncarnation::OAuth(revision.clone()),
        context.clone(),
    ));
    assert_eq!(runtime.stale_codex_model_manifests(["account-1"]).len(), 1);
    runtime.account_state.executors["account-1"]
        .token_authority
        .register(
            "account-1",
            TokenSet::new("replacement-access", None, None, None, 1, 1).unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    assert!(
        runtime
            .stale_codex_model_manifests(["account-1"])
            .is_empty()
    );
    assert!(!runtime.remember_authorized_codex_model_manifest(
        "account-1",
        manifest.clone(),
        AuthorizationIncarnation::OAuth(revision),
        context.clone(),
    ));
    assert_eq!(
        runtime.model_context_windows("gpt-test", ["account-1"]),
        Default::default()
    );
    runtime.remember_codex_model_manifest("account-1", manifest.clone(), 1);
    runtime.update_account_subscription_plan("account-1", Some("different-plan"));
    assert!(
        runtime
            .stale_codex_model_manifests(["account-1"])
            .is_empty()
    );
    assert!(!runtime.remember_authorized_codex_model_manifest(
        "account-1",
        manifest.clone(),
        AuthorizationIncarnation::Source,
        context,
    ));
    let context = runtime.codex_model_manifest_context("account-1").unwrap();
    runtime.update_account_models("account-1", &["gpt-new".into()]);
    assert!(!runtime.remember_authorized_codex_model_manifest(
        "account-1",
        manifest,
        AuthorizationIncarnation::Source,
        context,
    ));
}

#[test]
fn provider_image_metadata_does_not_change_unknown_model_capabilities() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    runtime.remember_codex_model_manifest("account-1", serde_json::json!({"models":[
        {"slug":"gpt-test", "input_modalities":["text"], "supported_reasoning_levels":[{"effort":"high","description":"high"}]}
    ]}), current_time_ms());
    let capabilities = runtime.model_capabilities("gpt-test");
    assert_eq!(capabilities.input_modalities, ["text"]);
    assert!(capabilities.reasoning_effort_levels.is_empty());
    assert_eq!(capabilities.tool_call, None);
}

#[test]
fn discovery_order_changes_do_not_invalidate_model_evidence() {
    let mut account = quota_account(QuotaSnapshot::default());
    account.models = vec!["Model-A".into(), "model-z".into()];
    let runtime = account_runtime(account, None);
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let scope = key.scope_snapshot();
    let discovered_text_models = || {
        let scheduler = runtime.lock_scheduler();
        crate::poison::mutex(&runtime.model_state.registry)
            .visible_models(&scheduler, &scope, &[WireApi::Responses], 0)
            .into_iter()
            .filter(|model| !crate::is_image_model_id(model))
            .collect::<Vec<_>>()
    };
    let context = runtime.codex_model_manifest_context("account-1").unwrap();

    assert_eq!(discovered_text_models(), ["Model-A", "model-z"]);
    assert!(runtime.update_account_models("account-1", &["model-z".into(), "Model-A".into()]));
    assert_eq!(discovered_text_models(), ["model-z", "Model-A"]);
    assert_eq!(
        runtime.codex_model_manifest_context("account-1"),
        Some(context)
    );
}

#[test]
fn cached_native_context_windows_belong_to_the_exact_model_and_account() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    runtime.remember_codex_model_manifest(
        "account-1",
        serde_json::json!({
            "models": [
                {
                    "slug": "gpt-test",
                    "context_window": 272_000,
                    "max_context_window": 872_000
                },
                {
                    "slug": "gpt-medium",
                    "context_window": 128_000,
                    "max_context_window": 256_000
                },
                {
                    "slug": "gpt-short",
                    "context_window": 272_000
                }
            ]
        }),
        current_time_ms(),
    );

    for (model, default_tokens, maximum_tokens) in [
        ("GPT-TEST", Some(272_000), Some(872_000)),
        ("gpt-medium", Some(128_000), Some(256_000)),
        ("gpt-short", Some(272_000), None),
        ("missing", None, None),
    ] {
        assert_eq!(
            runtime.model_context_windows(model, ["account-1"]),
            crate::catalog::context_policy::ModelContextWindows {
                default_tokens,
                maximum_tokens,
            }
        );
    }
    assert_eq!(
        runtime.model_context_windows("gpt-test", ["missing-account"]),
        Default::default()
    );
}
#[test]
fn client_reasoning_projection_respects_source_scope_and_adapter_limits() {
    let sources = [
        ("messages", WireApi::Messages),
        ("native", WireApi::Responses),
    ]
    .map(|(id, upstream)| {
        let mut configured = RuntimeSource::unrestricted(source(id, "synthetic", &["test"]));
        configured.protocol_config.capabilities = vec![ModelEndpointCapability {
            model_id: "test".into(),
            upstream_wire_api: upstream,
            status: CapabilityStatus::Declared,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::new(),
            reasoning_efforts: vec!["low".into(), "xhigh".into()],
            token_limits: Default::default(),
            service_tiers: None,
        }];
        configured
    });
    let runtime = GatewayRuntime::from_pool(
        sources.into(),
        vec![RuntimeLocalKey {
            source_ids: Some(vec!["messages".into()]),
            ..RuntimeLocalKey::unrestricted(key("key", "synthetic-pool"))
        }],
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(crate::model_metadata::ModelMetadataCatalogHandle::new(
                crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
                    r#"{"test/test":{"reasoning":true,"reasoning_effort_levels":["low","xhigh"]}}"#,
                )
                .unwrap(),
            )),
            ..GatewayRuntimeOptions::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer synthetic-pool")))
        .unwrap();
    assert_eq!(
        runtime.client_reasoning_levels(&key, "test", WireApi::Responses, false),
        ["low", "xhigh"]
    );
    assert_eq!(
        runtime.client_reasoning_levels(&key, "test", WireApi::Messages, false),
        ["low", "xhigh"]
    );
    runtime.update_key_scope(
        "key",
        CandidateScope {
            source_ids: Some(BTreeSet::from(["native".into()])),
            account_ids: None,
            ..CandidateScope::default()
        },
    );
    assert_eq!(
        runtime.client_reasoning_levels(&key, "test", WireApi::Responses, false),
        ["low", "xhigh"]
    );
    assert!(
        runtime
            .client_reasoning_levels(&key, "missing", WireApi::Responses, false)
            .is_empty()
    );
}
fn websocket_capability_runtime() -> GatewayRuntime {
    GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source",
            "provider",
            &["model-a"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key", "secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[test]
fn http3_respects_runtime_source_and_account_proxy_boundaries() {
    let mut proxied = source("proxied", "synthetic", &["model-a"]);
    proxied.proxy_url = Some("http://127.0.0.1:8080".to_string());
    let runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("direct", "synthetic", &["model-a"])),
            RuntimeSource::unrestricted(proxied),
        ],
        vec![RuntimeLocalKey::unrestricted(key("key", "secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    assert!(runtime.direct_http_route("direct"));
    assert!(!runtime.direct_http_route("proxied"));
    assert!(!runtime.direct_http_route("missing"));
    let account = quota_runtime(QuotaSnapshot::default());
    assert!(account.direct_http_route("account-1"));
    assert!(
        !RuntimeHttpClients::new(Some(&ProxyConfig::parse("http://127.0.0.1:8080").unwrap()))
            .unwrap()
            .direct
    );
}

#[test]
fn websocket_transport_capability_is_model_scoped_and_expires() {
    let runtime = websocket_capability_runtime();
    let authorization = AuthorizationIncarnation::Source;
    runtime.mark_websocket_http_only("source", "model-a", &authorization, 1_000);
    assert_eq!(
        runtime.websocket_transport_preference("source", "model-a", &authorization, 1_001),
        WebsocketTransportPreference::HttpOnly
    );
    assert_eq!(
        runtime.websocket_transport_preference("source", "model-b", &authorization, 1_001),
        WebsocketTransportPreference::Native
    );
    assert_eq!(
        runtime.websocket_transport_preference(
            "source",
            "model-a",
            &authorization,
            1_000 + WEBSOCKET_CAPABILITY_TTL_MS
        ),
        WebsocketTransportPreference::Native
    );
    runtime.mark_websocket_supported("source", "model-a", &authorization);
    assert_eq!(
        runtime.websocket_transport_preference("source", "model-a", &authorization, 1_001),
        WebsocketTransportPreference::Native
    );
}

#[test]
fn repeated_slow_handshakes_defer_only_the_same_route_and_authorization_briefly() {
    let runtime = websocket_capability_runtime();
    let authorization = AuthorizationIncarnation::Agent(1);
    runtime.observe_slow_websocket_handshake("route", "model-a", &authorization, 1_000);
    assert_eq!(
        runtime.websocket_transport_preference("route", "model-a", &authorization, 1_001),
        WebsocketTransportPreference::Native,
        "one slow handshake must not suppress the next native attempt"
    );
    runtime.observe_slow_websocket_handshake("route", "model-a", &authorization, 2_000);
    assert_eq!(
        runtime.websocket_transport_preference("route", "model-a", &authorization, 2_001),
        WebsocketTransportPreference::SlowHandshake
    );
    for (scope, model, incarnation) in [
        ("other-route", "model-a", authorization.clone()),
        ("route", "model-b", authorization.clone()),
        ("route", "model-a", AuthorizationIncarnation::Agent(2)),
    ] {
        assert_eq!(
            runtime.websocket_transport_preference(scope, model, &incarnation, 2_001),
            WebsocketTransportPreference::Native
        );
    }
    assert_eq!(
        runtime.websocket_transport_preference(
            "route",
            "model-a",
            &authorization,
            2_000 + WEBSOCKET_FAST_PATH_BACKOFF_MS
        ),
        WebsocketTransportPreference::Native,
        "native transport is eligible again after the short backoff"
    );
}

#[test]
fn websocket_success_clears_slow_observations_without_weakening_confirmed_rejections() {
    let runtime = websocket_capability_runtime();
    let authorization = AuthorizationIncarnation::Source;
    for at in [1_000, 2_000] {
        runtime.observe_slow_websocket_handshake("route", "model-a", &authorization, at);
    }
    runtime.mark_websocket_supported("route", "model-a", &AuthorizationIncarnation::Agent(2));
    assert_eq!(
        runtime.websocket_transport_preference("route", "model-a", &authorization, 2_001),
        WebsocketTransportPreference::SlowHandshake
    );
    runtime.mark_websocket_supported("route", "model-a", &authorization);
    assert_eq!(
        runtime.websocket_transport_preference("route", "model-a", &authorization, 2_001),
        WebsocketTransportPreference::Native
    );
    runtime.mark_websocket_http_only("route", "model-a", &authorization, 3_000);
    runtime.observe_slow_websocket_handshake("route", "model-a", &authorization, 4_000);
    assert_eq!(
        runtime.websocket_transport_preference(
            "route",
            "model-a",
            &authorization,
            4_000 + WEBSOCKET_FAST_PATH_BACKOFF_MS
        ),
        WebsocketTransportPreference::HttpOnly
    );
}
#[test]
fn messages_source_models_are_automatically_available_to_responses_clients() {
    let mut provider = source("anthropic-source", "provider-secret", &["claude-test"]);
    provider.wire_api = WireApi::Messages;
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(provider)],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();

    assert_eq!(
        runtime
            .visible_models_for_secret("local-secret", &[WireApi::Responses], current_time_ms(),),
        ["claude-test"]
    );
    assert_eq!(
        runtime.visible_models_for_secret("local-secret", &[WireApi::Messages], current_time_ms(),),
        ["claude-test"]
    );

    let route_ids = runtime
        .candidate_runtime_order()
        .into_iter()
        .map(|route| route.candidate_id)
        .collect::<Vec<_>>();
    assert_eq!(route_ids, vec!["anthropic-source"]);
    let scheduler = runtime.lock_scheduler();
    let candidate = scheduler
        .candidate("anthropic-source")
        .expect("source candidate");
    assert_eq!(
        candidate.model_protocols["claude-test"],
        BTreeSet::from(WireApi::ALL_NATIVE)
    );
}
#[tokio::test]
async fn source_capability_failure_does_not_permanently_hide_a_declared_model() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "upstream-secret",
            &["gpt-test"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let now_ms = current_time_ms();
    let _ = runtime.apply_usage_event(
        &UsageEvent {
            request_id: "request".into(),
            attempt: 1,
            local_key_id: "key-1".into(),
            source_id: "source-1".into(),
            candidate_id: Some("source-1".into()),
            account_id: None,
            account_token_generation: None,
            account_token_revision: None,
            client_context_id: None,
            routing: None,
            requested_model: Some("gpt-test".into()),
            resolved_model: Some("gpt-test".into()),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: WireApi::Responses,
            transport: crate::UsageTransport::Http,
            service_tier: DefaultServiceTier::Standard,
            applied_service_tier: None,
            success: false,
            http_status: StatusCode::BAD_REQUEST.as_u16(),
            error_category: Some("upstream_model_not_found".into()),
            tool_use: ToolUseDiagnostics::default(),
            cooldown_scope: Some("gpt-test".into()),
            retry_at_ms: Some(now_ms.saturating_add(60_000)),
            consecutive_failures: Some(1),
            latency_ms: 1,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: None,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_write_ttl: None,
            reasoning_tokens: None,
            output_tokens: None,
            total_tokens: None,
            upstream_error: None,
            quota_snapshot: None,
            image_usage: None,
        },
        now_ms,
    );

    let selection = runtime
        .select_and_reserve(
            &authenticated,
            "gpt-test",
            &[WireApi::Responses],
            &HashSet::new(),
            (None, None),
            now_ms,
        )
        .await;
    assert!(selection.is_some());
}
#[test]
fn source_connector_preserves_normalized_binding_and_model_order() {
    let source = source(
        "source-1",
        "upstream-secret",
        &[
            "gpt-5.6-sol",
            "claude-opus-5",
            "gpt-5.4-mini",
            "claude-sonnet-5",
        ],
    );
    let bindings = normalize_source_protocol_bindings(
        vec![
            SourceProtocolBinding {
                wire_api: WireApi::Messages,
                adapter: SourceAdapter::Native,
                reasoning_mode: MessagesReasoningMode::Disabled,
                cache_write_ttl: Default::default(),
                model_ids: vec!["claude-opus-5".into(), "claude-sonnet-5".into()],
            },
            SourceProtocolBinding {
                wire_api: WireApi::Responses,
                adapter: SourceAdapter::Native,
                reasoning_mode: MessagesReasoningMode::Disabled,
                cache_write_ttl: Default::default(),
                model_ids: vec!["gpt-5.6-sol".into(), "gpt-5.4-mini".into()],
            },
        ],
        source.wire_api,
        &source.models,
    )
    .unwrap();

    let connector = SourceConnector::new(&source, &bindings).unwrap();

    assert_eq!(connector.protocol_bindings(), bindings.as_slice());
    assert_eq!(
        connector
            .canonical_model_for(bindings[1].key(), "GPT-5.4-MINI")
            .as_deref(),
        Some("gpt-5.4-mini")
    );
    assert!(
        !connector
            .protocol_bindings()
            .iter()
            .any(|binding| binding.wire_api == WireApi::ChatCompletions)
    );
}
#[test]
fn reference_speed_choices_survive_temporary_route_health_changes() {
    let model = "gpt-future-synthetic";
    let runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("source-1", "synthetic-one", &[model])),
            RuntimeSource::unrestricted(source("source-2", "synthetic-two", &[model])),
        ]
        .into_iter()
        .map(|mut source| {
            source.protocol_config.endpoint_hint = Some(WireApi::Responses);
            source
        })
        .collect(),
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-pool",
        ))],
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(crate::model_metadata::ModelMetadataCatalogHandle::new(
                crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
                    r#"{"gpt-future-synthetic":{"service_tiers":["priority","ultrafast"]}}"#,
                )
                .unwrap(),
            )),
            ..GatewayRuntimeOptions::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let tiers = [
        DefaultServiceTier::Standard,
        DefaultServiceTier::Fast,
        DefaultServiceTier::Ultrafast,
    ];
    assert_eq!(runtime.model_supported_service_tiers(model), tiers);
    runtime
        .set_model_service_tier_overrides(BTreeMap::from([(
            model.into(),
            DefaultServiceTier::Ultrafast,
        )]))
        .unwrap();
    runtime.set_candidate_cooldown("source-1", model, current_time_ms() + 60_000);
    runtime.remove_candidate("source-2");
    assert_eq!(
        runtime.model_effective_service_tier(model),
        DefaultServiceTier::Ultrafast
    );
    assert_eq!(runtime.model_supported_service_tiers(model), tiers);
    assert_eq!(
        runtime.model_supported_service_tiers("claude-synthetic"),
        [DefaultServiceTier::Standard]
    );
}
#[test]
fn standard_tier_shortcut_matches_route_projection_after_catalog_and_membership_changes() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

    let model = "gpt-future-synthetic";
    let catalog = ModelMetadataCatalogHandle::new(ModelMetadataCatalog::empty());
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "synthetic",
            &[model],
        ))],
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-pool",
        ))],
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(catalog.clone()),
            ..GatewayRuntimeOptions::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime.authenticate_secret("synthetic-pool").unwrap();
    for payload in [
        r#"{"gpt-future-synthetic":{"reasoning":false}}"#,
        r#"{"gpt-future-synthetic":{"service_tiers":["priority"]}}"#,
        r#"{"gpt-future-synthetic":{"service_tiers":["priority","ultrafast"]}}"#,
        r#"{"gpt-future-synthetic":{"reasoning":false}}"#,
    ] {
        catalog.replace(ModelMetadataCatalog::from_models_dev_json(payload).unwrap());
        for lookup in [model, "MODEL-NOT-CONFIGURED"] {
            let scope = CandidateScope::default();
            let ids = runtime
                .lock_scheduler()
                .candidates()
                .filter(|candidate| candidate.is_configured(lookup, &WireApi::ALL_NATIVE, &scope))
                .map(|candidate| candidate.id.clone())
                .collect::<Vec<_>>();
            let routes = ids
                .iter()
                .filter_map(|id| {
                    runtime.executor_route(id, lookup, &scope, &WireApi::ALL_NATIVE, false)
                })
                .collect::<Vec<_>>();
            let expected = crate::catalog::model_service_tiers(
                lookup,
                &runtime.model_capabilities(lookup).service_tiers,
            )
            .into_iter()
            .filter(|tier| {
                *tier == DefaultServiceTier::Standard
                    || routes
                        .iter()
                        .any(|route| GatewayRuntime::route_supports_service_tier(route, *tier))
            })
            .collect::<Vec<_>>();
            assert_eq!(runtime.model_supported_service_tiers(lookup), expected);
            assert_eq!(
                runtime.client_service_tiers(&key, lookup, WireApi::Responses),
                expected
            );
            assert_eq!(
                runtime.account_service_tiers(&key, lookup),
                [DefaultServiceTier::Standard]
            );
        }
    }
    runtime.remove_candidate("source-1");
    assert_eq!(
        runtime.model_supported_service_tiers(model),
        [DefaultServiceTier::Standard]
    );
}

#[test]
fn legacy_image_base_model_configuration_remains_readable() {
    assert_eq!(
        normalize_image_base_model(Some(" auto ".into())).unwrap(),
        None
    );
    assert_eq!(
        normalize_image_base_model(Some("gpt-legacy".into()))
            .unwrap()
            .as_deref(),
        Some("gpt-legacy")
    );
}
#[test]
fn key_scope_and_prefix_filter_visible_models_without_scope_escalation() {
    let runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("source-a", "a", &["gpt-a"])),
            RuntimeSource::unrestricted(source("source-b", "b", &["gpt-b"])),
        ],
        vec![RuntimeLocalKey {
            key: key("key", "secret"),
            enabled: true,
            source_ids: Some(vec!["source-a".into()]),
            allowed_models: vec!["gpt-*".into()],
            excluded_models: vec!["gpt-b".into()],
            model_prefix: Some("team".into()),
        }],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
        .unwrap();
    assert_eq!(
        runtime.visible_models(&authenticated, &[WireApi::Responses], current_time_ms()),
        vec!["team/gpt-a"]
    );
    assert_eq!(
        runtime.visible_models_for_secret("secret", &[WireApi::Responses], current_time_ms()),
        vec!["team/gpt-a"]
    );
    assert!(
        runtime
            .visible_models_for_secret("wrong", &[WireApi::Responses], current_time_ms())
            .is_empty()
    );
    assert_eq!(
        runtime
            .resolve_model(&authenticated, "TEAM/gpt-a")
            .as_deref(),
        Some("gpt-a")
    );
}
#[test]
fn codex_aliases_resolve_without_shadowing_exact_model_ids() {
    let encoded = crate::codex_model_alias("vendor/model");
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source",
            "upstream-secret",
            &["vendor/model", &encoded],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key", "secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
        .unwrap();

    assert_eq!(
        runtime
            .resolve_visible_model(
                &authenticated,
                &encoded,
                &[WireApi::Responses],
                current_time_ms(),
            )
            .as_deref(),
        Some(encoded.as_str())
    );

    let alias = crate::codex_model_alias("vendor/model");
    let without_collision = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source",
            "upstream-secret",
            &["vendor/model"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key", "secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let authenticated = without_collision
        .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
        .unwrap();
    assert_eq!(
        without_collision
            .resolve_visible_model(
                &authenticated,
                &alias,
                &[WireApi::Responses],
                current_time_ms(),
            )
            .as_deref(),
        Some("vendor/model")
    );
}

fn mixed_catalog_runtime(
    source_models: &[&str],
    account_models: &[&str],
    options: GatewayRuntimeOptions,
) -> GatewayRuntime {
    let mut account = quota_account(QuotaSnapshot::default());
    account.models = account_models.iter().map(|model| (*model).into()).collect();
    account.quota = CandidateQuota::Exhausted;
    GatewayRuntime::from_mixed_pool(
        vec![RuntimeSource::unrestricted(source(
            "source",
            "synthetic-provider-key",
            source_models,
        ))],
        vec![account],
        vec![RuntimeMixedLocalKey {
            key: key("key-1", "local-secret"),
            enabled: true,
            source_ids: None,
            account_ids: None,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: Some("team".into()),
            wire_apis: None,
        }],
        RuntimeChatGptAuth {
            token_authority: Arc::new(TokenAuthority::new(1).unwrap()),
            refresh_adapter: Arc::new(NeverRefresh),
            persistence_adapter: Arc::new(NoopPersistence),
            refresh_skew_ms: 60_000,
            agent_identities: Default::default(),
        },
        options,
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[test]
fn account_catalog_preserves_pool_order_and_excludes_api_only_models() {
    let alias = crate::codex_model_alias("team/vendor/b-account");
    let literal = format!("team/{alias}");
    let runtime = mixed_catalog_runtime(
        &["vendor/z-api", &alias, "VENDOR/A-ACCOUNT"],
        &["vendor/a-account", "vendor/b-account"],
        GatewayRuntimeOptions {
            model_display_order: vec!["vendor/z-api".into(), "vendor/a-account".into()],
            ..GatewayRuntimeOptions::default()
        },
    );
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let protocols = &[WireApi::Responses];
    let now = current_time_ms();
    let pool = runtime.visible_models(&key, protocols, now);
    let accounts = runtime.visible_account_models(&key);
    assert_eq!(accounts, ["team/vendor/b-account", "team/vendor/a-account"]);
    assert!(pool.contains(&literal));
    assert!(pool.iter().any(|model| model == "team/vendor/z-api"));
    assert!(pool.iter().any(|model| model == "team/vendor/a-account"));
    for id in &pool {
        assert_eq!(
            runtime.resolve_visible_model(&key, id, protocols, now),
            runtime.resolve_model(&key, id)
        );
    }
    for id in &accounts {
        assert_eq!(
            runtime.resolve_visible_account_model(&key, id),
            runtime.resolve_model(&key, id)
        );
    }
    assert_eq!(
        runtime
            .resolve_visible_model(&key, &literal, protocols, now)
            .as_deref(),
        Some(alias.as_str())
    );
    assert_eq!(
        runtime
            .resolve_visible_account_model(&key, &alias)
            .as_deref(),
        Some("vendor/b-account")
    );
    assert_eq!(
        runtime
            .resolve_configured_account_model(&key, &alias)
            .as_deref(),
        Some("vendor/b-account")
    );
    assert!(
        runtime
            .resolve_visible_account_model(&key, "team/vendor/z-api")
            .is_none()
    );
    assert!(
        runtime
            .resolve_configured_account_model(&key, "team/vendor/z-api")
            .is_none()
    );
    assert!(
        runtime
            .resolve_visible_model(&key, "vendor/b-account", protocols, now)
            .is_none()
    );
}

#[test]
fn native_image_routing_does_not_publish_unlisted_inventory() {
    let published = "gpt-image-fixture-published";
    let unlisted = "gpt-image-fixture-unlisted";
    let runtime = mixed_catalog_runtime(
        &[published],
        &[published, unlisted],
        GatewayRuntimeOptions {
            native_codex_images_only: true,
            ..GatewayRuntimeOptions::default()
        },
    );
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let protocols = &[WireApi::Responses];
    let now = current_time_ms();
    let published_id = format!("team/{published}");
    let unlisted_id = format!("team/{unlisted}");
    let pool = runtime.visible_models(&key, protocols, now);
    assert!(pool.contains(&published_id));
    assert!(!pool.contains(&unlisted_id));
    // Native defaults are in the pool, but aren't part of the saved inventory.
    assert!(pool.contains(&format!("team/{}", crate::IMAGE_API_MODEL)));
    assert_eq!(
        runtime.visible_account_models(&key).as_slice(),
        std::slice::from_ref(&published_id)
    );
    assert_eq!(
        runtime
            .resolve_visible_account_model(&key, &published_id)
            .as_deref(),
        Some(published)
    );
    assert!(
        runtime
            .resolve_visible_account_model(&key, &unlisted_id)
            .is_none()
    );
    assert!(
        runtime
            .resolve_visible_model(&key, &unlisted_id, protocols, now)
            .is_none()
    );
    assert_eq!(
        runtime
            .resolve_image_model(&key, &unlisted_id, protocols, now)
            .as_deref(),
        Some(unlisted)
    );
}

#[test]
fn configured_model_resolution_accepts_temporary_health_outage_but_not_unknown_models() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source",
            "upstream-secret",
            &["gpt-test"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key", "secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
        .unwrap();
    assert!(runtime.set_candidate_health("source", CandidateHealth::Unhealthy));

    assert!(
        runtime
            .resolve_visible_model(
                &authenticated,
                "gpt-test",
                &[WireApi::Responses],
                current_time_ms(),
            )
            .is_none()
    );
    assert_eq!(
        runtime
            .resolve_configured_model(&authenticated, "gpt-test", &[WireApi::Responses])
            .as_deref(),
        Some("gpt-test")
    );
    assert!(
        runtime
            .resolve_configured_model(&authenticated, "unknown", &[WireApi::Responses])
            .is_none()
    );
}
#[test]
fn global_hidden_models_apply_to_listing_and_requests() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-a",
            "a",
            &["gpt-new", "gpt-old"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key", "secret"))],
        GatewayRuntimeOptions {
            hidden_models: vec!["GPT-OLD".into()],
            ..GatewayRuntimeOptions::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
        .unwrap();

    assert_eq!(
        runtime.visible_models(&authenticated, &[WireApi::Responses], current_time_ms()),
        vec!["gpt-new"]
    );
    assert!(runtime.resolve_model(&authenticated, "gpt-old").is_none());
}
