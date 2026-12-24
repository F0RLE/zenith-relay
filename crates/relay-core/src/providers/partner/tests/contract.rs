use super::*;

#[test]
fn documented_partner_policy_matches_both_audiences() {
    use crate::providers::connectors::inventory_tests::check_table;

    for host in [Access::Desktop, Access::Hosted] {
        let mut rows = Vec::new();
        for provider in Provider::ALL {
            let mut application = app(provider, host);
            let info = json!(application.connector_info(host).unwrap());
            let policy = &info["grant_policy"];
            let mut capacity = policy["capacity_scope"].as_str().unwrap().to_owned();
            if provider.supports_account_lookup() {
                application.verify_account = Some(true);
                let verified = json!(application.connector_info(host).unwrap());
                capacity.push_str(" → ");
                capacity.push_str(verified["grant_policy"]["capacity_scope"].as_str().unwrap());
            }
            let refresh = if policy["refresh_supported"].as_bool().unwrap() {
                "Yes"
            } else {
                "No"
            };
            let discovery = policy["model_discovery"].as_str().unwrap();
            let reader = policy["quota_reader"].as_str().unwrap_or("None");
            let name = info["provider"].as_str().unwrap();
            let routes = info["routes"].as_array().unwrap();
            let transport = &routes[0]["transport"];
            assert!(routes.iter().all(|r| r["transport"] == *transport));
            let transport = transport.as_str().unwrap();
            rows.push(format!(
                "| `{name}` | {capacity} | {refresh} | {reader} | {discovery} | {transport} |"
            ));
        }
        check_table("## Partner grant policy", rows);
    }
}

#[test]
fn verification_and_disabled_registrations_never_publish_inference() {
    for provider in Provider::ALL {
        for host in [Access::Desktop, Access::Hosted] {
            assert!(app(provider, Access::Off).connector_info(host).is_none());
            let mut enabled = app(provider, host);
            let other = if host == Access::Desktop {
                Access::Hosted
            } else {
                Access::Desktop
            };
            assert!(enabled.connector_info(other).is_none());
            enabled.extra_usage_disabled = false;
            assert!(enabled.connector_info(host).is_some());
            enabled.access = Access::SignIn;
            assert_eq!(
                json!(enabled.connector_info(host).unwrap()),
                json!({
                    "provider": provider, "display_name": provider.name(),
                    "access": "sign_in", "method": provider.descriptor()
                })
            );
        }
    }
}

#[test]
fn declarations_cover_only_native_routes_and_keep_host_policy_separate() {
    for host in [Access::Desktop, Access::Hosted] {
        let hosted = host == Access::Hosted;
        let mut count = 0;
        for provider in Provider::ALL {
            let info = json!(app(provider, host).connector_info(host).unwrap());
            assert_eq!(info["method"], json!(provider.descriptor()));
            assert_eq!(info["access"], json!(host));
            assert_eq!(info["provider"], json!(provider));
            let policy = &info["grant_policy"];
            assert_eq!(policy["refresh_supported"], provider.renewable());
            let scope = if hosted {
                "one_approved_endpoint"
            } else {
                "all_listed"
            };
            assert_eq!(policy["route_scope"], scope);
            let reader = match provider {
                Provider::Antigravity | Provider::GoogleUltra | Provider::Devin => {
                    Some("provider_counter")
                }
                Provider::KimiAi | Provider::KimiCom => Some("subscription_usage"),
                _ => None,
            };
            assert_eq!(policy["quota_reader"], json!(reader));
            let rpc = matches!(provider, Provider::Antigravity | Provider::Devin);
            assert_eq!(
                policy["model_discovery"],
                if rpc { "provider_rpc" } else { "models" }
            );
            let native = provider.route().unwrap().upstream;
            let routes = info["routes"].as_array().unwrap();
            let variants = if hosted { provider.routes().count() } else { 1 };
            assert_eq!(routes.len(), native.len() * variants);
            let potential = json!(provider.native_routes(hosted, false));
            assert_eq!(potential.as_array().unwrap().len(), native.len());
            assert!(
                potential
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r.get("endpoint").is_none())
            );
            assert_eq!(info.get("upstream"), (!hosted).then_some(&json!(native)));
            let transport = match provider {
                Provider::Antigravity => "cloud_code",
                Provider::Devin => "connect_rpc",
                Provider::GoogleUltra => "interactions_per_user_quota",
                _ => "native_http",
            };
            for (route, &wire) in routes.iter().zip(native.iter().cycle()) {
                count += 1;
                assert_eq!(route["wire_api"], json!(wire));
                assert_eq!(route["transport"], transport);
                if hosted {
                    let endpoint = route["endpoint"].as_str().unwrap();
                    assert_eq!(Provider::hosted_route(endpoint), Some((provider, wire)));
                    assert_eq!(route["declared_features"], json!(["text", "streaming"]));
                } else {
                    assert!(route.get("endpoint").is_none());
                    assert_eq!(
                        route["declared_features"],
                        json!(["text", "streaming", "function_tools"])
                    );
                }
                assert!(route.get("model_id").is_none() && route.get("status").is_none());
            }
            let raw = info.to_string();
            for private in ["fixture-app", "127.0.0.1", "client_id", "redirect_uri"] {
                assert!(!raw.contains(private));
            }
        }
        assert_eq!(count, if hosted { 25 } else { 16 });
    }
}

#[test]
fn cache_keys_do_not_imply_continuation_or_widen_hosted_http() {
    use Access::{Desktop, Hosted};
    use Provider::*;
    use WireApi::*;
    const OFF: &str = "not_exposed";
    const KEY: &str = "prompt_cache_key";
    const SCOPED: &str = "scoped_prompt_cache_key";
    let check = |host, provider, wire: WireApi, cache: &str, resume: &str| {
        let info = json!(app(provider, host).connector_info(host).unwrap());
        let route = info["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["wire_api"] == wire.as_str())
            .unwrap();
        assert_eq!(route["cache_input"], cache, "{provider:?} {wire:?}");
        assert_eq!(route["continuation"], resume, "{provider:?} {wire:?}");
        let (reference, state, history) = match resume {
            "local_replay" => ("previous_response_id", "not_used", "local_replay"),
            "continuation_token" => ("continuationToken", "owner_bound", "full_input"),
            "unknown" => ("unknown", "unknown", "unknown"),
            OFF => (OFF, "not_used", "full_input"),
            reference => (reference, "owner_bound", "delta_when_bound"),
        };
        assert_eq!(route["client_reference"], reference);
        assert_eq!(route["upstream_state"], state);
        assert_eq!(route["history_delivery"], history);
        assert_eq!(route["cache_evidence"], "reported_usage_only");
    };
    check(Desktop, Claude, Messages, "cache_control", "message_thread");
    check(Hosted, Claude, Messages, OFF, "message_thread");
    check(Desktop, GrokBuild, Responses, KEY, "local_replay");
    check(Hosted, GrokBuild, Responses, SCOPED, OFF);
    for host in [Desktop, Hosted] {
        check(
            host,
            GoogleUltra,
            GeminiInteractions,
            OFF,
            "previous_interaction_id",
        );
        check(host, Antigravity, Gemini, OFF, "continuation_token");
        check(host, Devin, ChatCompletions, OFF, OFF);
    }
    for provider in [KimiAi, KimiCom] {
        check(Desktop, provider, Responses, KEY, "unknown");
        check(Desktop, provider, ChatCompletions, KEY, OFF);
        check(Desktop, provider, Messages, "unknown", "unknown");
        check(Hosted, provider, Responses, SCOPED, OFF);
        check(Hosted, provider, ChatCompletions, OFF, OFF);
        check(Hosted, provider, Messages, OFF, OFF);
    }
    for provider in [MuseCode, Copilot] {
        check(Desktop, provider, ChatCompletions, "unknown", OFF);
        check(Hosted, provider, ChatCompletions, OFF, OFF);
        check(Desktop, provider, Responses, "unknown", "unknown");
        check(Hosted, provider, Responses, "unknown", OFF);
    }
    check(Desktop, Copilot, Messages, "unknown", "unknown");
    check(Hosted, Copilot, Messages, OFF, OFF);
}

#[test]
fn grant_policy_is_not_a_receipt_or_an_identity_override() {
    for (provider, principal) in [(Provider::KimiAi, false), (Provider::Claude, true)] {
        let config = app(provider, Access::Desktop);
        let info = json!(config.connector_info(Access::Desktop).unwrap());
        let policy = &info["grant_policy"];
        assert_eq!(
            policy["capacity_scope"],
            if principal { "principal" } else { "issuer" }
        );
        assert_eq!(policy["refresh_supported"], true);
        let issue = |ids: Option<&[&str]>| {
            let mut token = tokens(provider, "fixture-access");
            token.refresh = None;
            StoredGrant::issue(&config, "source", ids, token, None)
        };
        let ids = &["user", "org"][..];
        assert!(issue((!principal).then_some(ids)).is_err());
        assert!(issue(Some(&[])).is_err());
        let grant = issue(principal.then_some(ids)).unwrap();
        let receipt = json!(grant.info());
        assert_eq!(receipt["canReauthorize"], principal);
        assert_eq!(receipt["renewable"], false);
        assert!(receipt.get("subscriptionActive").is_none());
    }
}
