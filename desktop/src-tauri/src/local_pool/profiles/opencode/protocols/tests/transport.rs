use super::*;
use crate::local_pool::profiles::opencode::{refresh::owns_connection, tests::source};
use OpenCodeTransport::{Auto, Http, Websocket};

const BASE: &str = "http://127.0.0.1:14998/v1";
const KEY: &str = "synthetic";
const HTTP_PACKAGE: &str = "@opencode/ai/providers/openai-compatible/responses";

#[test]
fn pool_transport_changes_only_responses_and_stays_refreshable_in_both_directions() {
    let models = [
        model("first", WireApi::Responses),
        model("second", WireApi::Messages),
        model("third", WireApi::ChatCompletions),
        model("fourth", WireApi::Gemini),
    ];
    let mut config = Map::new();
    apply(&mut config, BASE, KEY, &models, None).unwrap();
    assert!(owns_connection(&config, BASE, KEY, true));
    config.insert("model".into(), "zenith-relay/first#high".into());
    let providers = config.get_mut(PROVIDERS_KEY).unwrap();
    providers[PROVIDER_ID]["settings"]["timeout"] = 45000.into();
    providers[PROVIDER_ID]["models"]["first"]["name"] = "Custom".into();
    let before = providers.clone();

    for (choice, package, transport) in [
        (Auto, WS_PACKAGE, "websocket"),
        (Http, HTTP_PACKAGE, "http"),
        (Websocket, WS_PACKAGE, "websocket"),
    ] {
        apply(&mut config, BASE, KEY, &models, Some(choice)).unwrap();
        assert!(owns_connection(&config, BASE, KEY, true));
        assert_eq!(config["model"], "zenith-relay/first#high");
        let providers = &config[PROVIDERS_KEY];
        for (_, id, _) in GROUPS.into_iter().skip(1) {
            assert_eq!(providers[id], before[id]);
        }
        let responses = &providers[PROVIDER_ID];
        assert_eq!(responses["package"], package);
        assert_eq!(responses["models"]["first"]["name"], "Custom");
        assert_eq!(
            responses["settings"],
            json!({"baseURL":BASE, "apiKey":KEY, "transport":transport, "timeout":45000})
        );
        let previous = config.clone();
        apply(&mut config, BASE, KEY, &models, Some(choice)).unwrap();
        assert_eq!(config, previous);
    }
    assert!(!owns_connection(&config, BASE, KEY, false));
    for field in [
        "/package",
        "/settings/apiKey",
        "/settings/baseURL",
        "/settings/transport",
    ] {
        let mut changed = config.clone();
        let provider = &mut changed.get_mut(PROVIDERS_KEY).unwrap()[PROVIDER_ID];
        *provider.pointer_mut(field).unwrap() = "external".into();
        assert!(!owns_connection(&changed, BASE, KEY, true), "{field}");
    }
}

#[test]
fn auto_does_not_assume_native_responses_for_a_converted_only_model() {
    let mut bridged = model("bridged", WireApi::Messages);
    bridged
        .protocol_routes
        .retain(|r| r.client_wire_api == WireApi::Responses);
    let models = [model("native", WireApi::Responses), bridged];
    let mut config = Map::new();
    for (choice, package) in [
        (Auto, HTTP_PACKAGE),
        (Websocket, WS_PACKAGE),
        (Auto, HTTP_PACKAGE),
    ] {
        apply(&mut config, BASE, KEY, &models, Some(choice)).unwrap();
        let responses = &config[PROVIDERS_KEY][PROVIDER_ID];
        assert_eq!(responses["package"], package);
        assert_eq!(responses["models"].as_object().unwrap().len(), 2);
    }
}

#[test]
fn direct_source_does_not_inherit_the_pool_channel() {
    let ids = vec!["first".into()];
    let mut direct = source(vec![zenith_relay_core::SourceProtocolBinding::legacy(
        WireApi::Responses,
        &ids,
    )]);
    direct.models = ids;
    let metadata = ModelMetadataCatalog::from_models_dev_json(r#"{"test/first":{}}"#).unwrap();
    for choice in [Http, Websocket] {
        let mut config = Map::new();
        apply(
            &mut config,
            BASE,
            KEY,
            &[
                model("first", WireApi::Responses),
                model("second", WireApi::Messages),
            ],
            Some(choice),
        )
        .unwrap();
        let messages = "zenith-relay-messages";
        config.get_mut(PROVIDERS_KEY).unwrap()[messages]["settings"]["transport"] = "http".into();
        apply_source(&mut config, &direct, "direct", &metadata, true).unwrap();
        assert_eq!(
            config[PROVIDERS_KEY][messages]["settings"]["transport"],
            "http"
        );
        let responses = &config[PROVIDERS_KEY][PROVIDER_ID];
        assert_eq!(responses["package"], HTTP_PACKAGE);
        assert!(responses["settings"].get("transport").is_none());
        assert!(owns_connection(&config, &direct.base_url, "direct", false));
    }
}
