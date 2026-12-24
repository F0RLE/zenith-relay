use super::*;

#[test]
fn catalog_endpoint_paths_declare_only_the_exact_native_protocols() {
    for field in [
        "supported_endpoint_types",
        "supportedEndpointTypes",
        "supported_endpoints",
        "endpoints",
    ] {
        for (paths, available) in [
            (vec!["/responses"], vec![WireApi::Responses]),
            (vec!["/chat/completions"], vec![WireApi::ChatCompletions]),
            (vec!["/api/v1/responses"], vec![WireApi::Responses]),
            (
                vec!["/api/v1/chat/completions"],
                vec![WireApi::ChatCompletions],
            ),
            (vec!["/api/v1/messages"], vec![WireApi::Messages]),
            (
                vec!["/api/v1/messages", "/api/v1/responses"],
                vec![WireApi::Messages, WireApi::Responses],
            ),
            (
                vec!["/api/v1/videos", "/api/v1/images", "/api/alpha/extractions"],
                vec![],
            ),
            (
                vec![
                    "https://other.example.test/api/v1/responses",
                    "/api/v1/responses/extra",
                    "/responses/compact",
                    "/prefix/chat/completions",
                    "/chat/completions?stream=true",
                ],
                vec![],
            ),
            (vec![], vec![]),
        ] {
            let mut model = json!({"id":"synthetic-model"});
            model[field] = json!(paths);
            let observations = catalog_capabilities(&json!({"data":[model]}), 42);
            assert_eq!(observations.len(), WireApi::ALL.len(), "{field}");
            for observation in observations {
                assert_eq!(
                    observation.status,
                    if available.contains(&observation.upstream_wire_api) {
                        CapabilityStatus::Declared
                    } else {
                        CapabilityStatus::Unsupported
                    },
                    "{field}: {:?}",
                    observation.upstream_wire_api
                );
                assert_eq!(observation.origin, CapabilityOrigin::Catalog);
                assert!(observation.features.is_empty());
                assert!(observation.reasoning_efforts.is_empty());
            }
        }
    }
}

#[test]
fn copilot_discovery_replaces_only_this_accounts_physical_routes() {
    use crate::providers::{keys::KeyAccess, partner::Provider};

    let route = Provider::Copilot.route().unwrap();
    let access = KeyAccess {
        connector: route.connector,
        grant_expires_at_ms: Some(1000),
        extra_usage_disabled: true,
        reserve_basis_points: 0,
    };
    let mut config = SourceProtocolConfig::default();
    access.bind_protocol(route.base_url, &mut config).unwrap();
    let models = ["mixed".into(), "responses-only".into()];
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[
            {"id":"mixed","supported_endpoints":["/responses","/chat/completions","/v1/messages"]},
            {"id":"responses-only","supported_endpoints":["/responses"]}
        ]}),
        42,
    ));
    let bindings = config
        .resolve(route.base_url, &models, &[], WireApi::ChatCompletions)
        .unwrap();
    access.validate_routes(route.base_url, &bindings).unwrap();
    assert_eq!(
        upstreams(&bindings, "mixed"),
        BTreeSet::from([
            WireApi::Responses,
            WireApi::Messages,
            WireApi::ChatCompletions
        ])
    );
    assert_eq!(
        upstreams(&bindings, "responses-only"),
        BTreeSet::from([WireApi::Responses])
    );

    // A fresh exclusion wins even when the previously resolved routes are still cached.
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[
            {"id":"mixed","supported_endpoints":["/responses","/v1/messages"]},
            {"id":"responses-only","supported_endpoints":["/responses"]}
        ]}),
        43,
    ));
    let refreshed = config
        .resolve(route.base_url, &models, &bindings, WireApi::ChatCompletions)
        .unwrap();
    assert_eq!(
        upstreams(&refreshed, "mixed"),
        BTreeSet::from([WireApi::Responses, WireApi::Messages])
    );
    assert_eq!(
        upstreams(&refreshed, "responses-only"),
        BTreeSet::from([WireApi::Responses])
    );
    assert!(upstreams(&bindings, "mixed").contains(&WireApi::ChatCompletions));
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[{"id":"mixed","supported_endpoints":[]}]}),
        44,
    ));
    let denied = config
        .resolve(
            route.base_url,
            &models,
            &refreshed,
            WireApi::ChatCompletions,
        )
        .unwrap();
    assert!(upstreams(&denied, "mixed").is_empty());
    assert_eq!(
        upstreams(&denied, "responses-only"),
        BTreeSet::from([WireApi::ChatCompletions])
    );
}

#[test]
fn published_endpoint_paths_keep_pins_and_manual_exclusions_after_reload() {
    let base = "https://source.example.test/api/v1";
    let models = vec!["synthetic-model".into()];
    for (pin, excluded) in [
        (None, false),
        (Some(WireApi::ChatCompletions), false),
        (None, true),
    ] {
        let mut config = SourceProtocolConfig {
            endpoint_hint: pin,
            ..Default::default()
        };
        if excluded {
            config.capabilities.push(
                serde_json::from_value(json!({
                    "modelId":"synthetic-model","upstreamWireApi":"responses",
                    "status":"unsupported","origin":"manual","checkedAtMs":1
                }))
                .unwrap(),
            );
        }
        config.merge_catalog(catalog_capabilities(
            &json!({"data":[{
                "id":"synthetic-model","endpoints":["/api/v1/responses"]
            }]}),
            42,
        ));
        let restored: SourceProtocolConfig =
            serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        let routes = restored
            .resolve(base, &models, &[], WireApi::ChatCompletions)
            .unwrap();
        if pin.is_some() || excluded {
            assert!(routes.is_empty());
        } else {
            assert_eq!(
                upstreams(&routes, "synthetic-model"),
                BTreeSet::from([WireApi::Responses])
            );
            assert!(
                routes
                    .iter()
                    .filter(|route| route.wire_api == WireApi::Responses)
                    .all(|route| route.adapter == SourceAdapter::Native)
            );
        }
    }
}

#[test]
fn existing_endpoint_fields_take_precedence_over_published_path_aliases() {
    for (model, expected) in [
        (
            json!({"id":"synthetic-model","supported_endpoint_types":["messages"],"endpoints":["/api/v1/responses"]}),
            WireApi::Messages,
        ),
        (
            json!({"name":"models/synthetic-model","supportedGenerationMethods":["generateContent"],"endpoints":["/api/v1/responses"]}),
            WireApi::Gemini,
        ),
    ] {
        let observations = catalog_capabilities(&json!({"data":[model]}), 42);
        assert_eq!(
            observations
                .iter()
                .filter(|row| row.status.available())
                .map(|row| row.upstream_wire_api)
                .collect::<Vec<_>>(),
            [expected]
        );
    }
}

#[test]
fn catalog_declares_interactions_separately_from_generate_content() {
    let base = "https://source.example.test/v1";
    let models = vec!["gemini-test".into()];
    let catalog = reference_catalog();
    for (row, expected) in [
        (
            json!({"id":"gemini-test","endpoints":["/v1/interactions"]}),
            WireApi::GeminiInteractions,
        ),
        (
            json!({"id":"gemini-test","supportedEndpointTypes":["/v1beta/interactions"],
                "supportedGenerationMethods":["generateContent"]}),
            WireApi::GeminiInteractions,
        ),
        (
            json!({"name":"models/gemini-test","supportedGenerationMethods":["generateContent"]}),
            WireApi::Gemini,
        ),
    ] {
        let mut config = SourceProtocolConfig::automatic(base);
        config.merge_catalog(catalog_capabilities(&json!({"models":[row]}), 42));
        let routes = config
            .resolve_with_catalog(base, &models, &[], WireApi::Responses, Some(&catalog))
            .unwrap();
        assert_eq!(
            upstreams(&routes, "gemini-test"),
            BTreeSet::from([expected])
        );
        assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    }
}
