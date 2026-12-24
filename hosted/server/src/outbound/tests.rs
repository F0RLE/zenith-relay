use super::*;
use crate::fixture_files;

const ORIGIN: &str = "https://provider.example/v1";
const SOURCE: Uuid = Uuid::from_u128(17);

fn entry(source: Uuid, endpoint: &str, ipv4: &str) -> String {
    format!(
        "\n[[network.outbound_policy.text_sources]]\nsource = '{source}'\nendpoint = '{endpoint}'\nipv4 = '{ipv4}'\n"
    )
}

fn config(approval: &str) -> Result<crate::config::Config, &'static str> {
    crate::config::Config::parse(&format!(
        "{}{approval}",
        include_str!("../../config.example.toml")
    ))
}

#[test]
fn subscription_keys_are_enabled_by_default_and_auth_switches_exclude_them() {
    let parse = |switches: &str| config(&format!("\n[network.auth]\n{switches}"));
    for (switches, count) in [
        ("", 9),
        ("kimi_code = true", 9),
        ("minimax_plan = false", 6),
        ("minimax_plan = true\nkimi_code = false", 3),
        ("minimax_plan = true\nkimi_code = true", 9),
    ] {
        let network = parse(switches).unwrap().network;
        assert!(network.partner_oauth.is_empty());
        let routes = subscription_routes(&network.subscription_keys());
        assert_eq!(routes.len(), count);
        for route in routes {
            assert!(network.subscription_keys().iter().any(|key| {
                key.connector() == route.connector
                    && key.hosted_base(&route.endpoint, route.wire_api).is_some()
            }));
        }
    }
    assert_eq!(
        parse("").unwrap().network.subscription_keys(),
        SubscriptionKey::ALL.to_vec()
    );
    assert_eq!(
        parse("minimax_plan = false")
            .unwrap()
            .network
            .subscription_keys(),
        vec![SubscriptionKey::KimiCode]
    );
    assert_eq!(
        parse("kimi_code = false")
            .unwrap()
            .network
            .subscription_keys(),
        vec![SubscriptionKey::MinimaxPlan]
    );
    let legacy = config("\n[network]\nsubscription_extra_usage_disabled = []\n")
        .unwrap()
        .network;
    assert_eq!(legacy.subscription_keys(), SubscriptionKey::ALL.to_vec());
    assert!(
        parse("kimi_ai = true")
            .unwrap()
            .network
            .partner_oauth
            .is_empty()
    );
    assert!(
        key_connectors()
            .iter()
            .all(|route| !route.connector.subscription())
    );
}

#[test]
fn grok_oauth_and_xai_keys_cannot_share_an_inference_approval() {
    let root = "https://api.x.ai/v1";
    let grant = "relay-grant-v1:grok_build:fixture";
    let approval = |endpoint: &str, extra: &str| {
        config(&format!("{}{extra}", entry(SOURCE, endpoint, "1.1.1.1")))
            .map(|c| c.network.outbound_policy)
    };
    let extra = "grok_catalog_ipv4 = '1.0.0.1'\nworker_egress = true\n";
    assert!(approval(ORIGIN, extra).is_err());
    assert!(approval(root, "grok_catalog_ipv4 = '127.0.0.1'").is_err());
    let policy = approval(root, "").unwrap();
    let key_route = policy.text_route(SOURCE, root, false).unwrap();
    assert_eq!(key_route.inference_endpoint(), root);
    assert!(key_route.check_credential(grant).is_err());
    assert!(key_route.check_credential("static").is_ok());
    let policy = approval(root, extra).unwrap();
    let route = policy.text_route(SOURCE, root, false).unwrap();
    assert!(route.check_credential("static").is_err());
    assert!(route.check_credential(grant).is_ok());
    assert_eq!(
        route.inference_endpoint(),
        "https://cli-chat-proxy.grok.com/v1"
    );
    assert_eq!(policy.worker_targets(), "1.1.1.1");
    assert!(
        route
            .transport(None, None, None)
            .unwrap()
            .catalog_client
            .is_some()
    );
}

#[test]
fn nested_key_routes_require_an_exact_public_pin_per_protocol() {
    assert!(!valid_metered_key(b"hf_oauth_fixture"));
    for route in key_connectors() {
        let endpoint = &route.endpoint;
        assert!(
            OutboundPolicy::default()
                .text_route(SOURCE, endpoint, false)
                .is_err()
        );
        let policy = config(&entry(SOURCE, endpoint, "1.1.1.1"))
            .unwrap()
            .network
            .outbound_policy;
        let approved = policy.text_route(SOURCE, endpoint, false).unwrap();
        assert_eq!(approved.wire_api(), route.wire_api);
        assert!(policy.text_route(SOURCE, ORIGIN, false).is_err());
    }
    for altered in [
        "https://provider.example/api/v1",
        "https://openrouter.ai/api/v1/interactions",
        "https://openrouter.ai.example/api/v1",
        "https://api.minimax.io/anthropic/v1",
        "https://api.minimax.io/anthropic/v1/chat/completions",
        "https://api.moonshot.ai/anthropic/v1",
        "https://api.moonshot.cn/anthropic/v1/chat/completions",
        "https://api.moonshot.ai.example.test/anthropic/v1/messages",
        "http://127.0.0.1:9000/api/v1",
    ] {
        assert!(!valid_text_endpoint(altered));
    }
}

#[test]
fn text_approval_is_exact_and_never_bypasses_a_proxy() {
    let no_approval = OutboundPolicy::default();
    assert!(no_approval.text_route(SOURCE, ORIGIN, false).is_err());
    let c = config(&entry(SOURCE, ORIGIN, "1.1.1.1")).unwrap();
    let policy = c.network.outbound_policy;
    let approved = policy.text_route(SOURCE, ORIGIN, false).unwrap();
    assert_eq!(approved.direct_ipv4(), Some(Ipv4Addr::new(1, 1, 1, 1)));
    assert!(policy.text_route(Uuid::nil(), ORIGIN, false).is_err());
    assert!(policy.text_route(SOURCE, ORIGIN, true).is_err());
    assert!(approved.client(Some("http://127.0.0.1:90/")).is_err());
    for altered in [
        "https://another.example/v1",
        "https://provider.example/other",
        "http://127.0.0.1:8080/v1",
    ] {
        assert!(policy.text_route(SOURCE, altered, false).is_err());
    }
    let duplicate = format!(
        "{}{}",
        entry(SOURCE, ORIGIN, "1.1.1.1"),
        entry(SOURCE, ORIGIN, "1.0.0.1")
    );
    assert!(config(&duplicate).is_err());
}

#[test]
fn pinned_proxies_need_the_exact_route_and_never_become_worker_targets() {
    let base = entry(SOURCE, ORIGIN, "1.1.1.1");
    let proxy = "proxy = { host = 'proxy.example', port = 8443, ipv4 = '1.0.0.1', revision = 2, ceiling = 7 }\n";
    let raw = Some("https://proxy.example:8443/");
    let policy = config(&format!("{base}{proxy}"))
        .unwrap()
        .network
        .outbound_policy;
    assert!(policy.worker_targets().is_empty());
    assert!(policy.text_route(SOURCE, ORIGIN, false).is_err());
    let route = policy.text_route(SOURCE, ORIGIN, true).unwrap();
    assert!(route.client(raw).is_err());
    assert!(route.transport(raw, Some(2), Some([5; 32])).is_ok());
    for (url, revision) in [
        (raw, 1),
        (None, 2),
        (Some("https://another.example:8443/"), 2),
        (Some("http://proxy.example:8443/"), 2),
        (Some("https://proxy.example:9443/"), 2),
    ] {
        assert!(route.transport(url, Some(revision), Some([5; 32])).is_err());
    }
    assert!(config(&format!("{base}{proxy}worker_egress = true")).is_err());
    assert!(config(&format!("{base}{}", proxy.replace("1.0.0.1", "127.0.0.1"))).is_err());
    let other = entry(Uuid::from_u128(42), ORIGIN, "1.1.1.1");
    assert!(
        config(&format!(
            "{base}{proxy}{other}{}",
            proxy.replace("7 }", "8 }")
        ))
        .is_err()
    );
    let approved = config(&format!(
        "{base}worker_egress = true\n{other}worker_egress = true"
    ))
    .unwrap();
    assert_eq!(approved.network.outbound_policy.worker_targets(), "1.1.1.1");
}

#[test]
fn sibling_text_endpoints_each_need_approval_with_the_same_destination() {
    let messages = "https://provider.example/v1/messages";
    let gemini = "https://provider.example/v1beta";
    let first = entry(SOURCE, ORIGIN, "1.1.1.1");
    for disallowed in [
        entry(SOURCE, ORIGIN, "1.1.1.1"),
        entry(SOURCE, messages, "1.0.0.1"),
        entry(SOURCE, "https://another.example/v1/messages", "1.1.1.1"),
    ] {
        assert!(config(&format!("{first}{disallowed}")).is_err());
    }
    let c = config(&format!("{first}{}", entry(SOURCE, messages, "1.1.1.1"))).unwrap();
    let policy = c.network.outbound_policy;
    assert!(policy.text_route(SOURCE, ORIGIN, false).is_ok());
    assert!(policy.text_route(SOURCE, messages, false).is_ok());
    assert!(policy.text_route(SOURCE, gemini, false).is_err());
    assert!(policy.text_route(SOURCE, messages, true).is_err());
    assert!(
        policy
            .qualified_text_route(SOURCE, messages, false, Some(Ipv4Addr::new(1, 0, 0, 1)))
            .is_err()
    );
}

#[test]
fn invalid_destinations_never_enter_the_policy() {
    for endpoint in [
        "http://provider.example/v1",
        "https://provider.example:443/v1",
        "https://provider.example:8443/v1",
        "https://provider.example./v1",
        "https://PROVIDER.example/v1",
        "https://127.0.0.1/v1",
        "https://[::1]/v1",
        "https://user:pass@provider.example/v1",
        "https://provider.example/v1?q=1",
        "https://provider.example/v1#part",
        "https://provider.example/v1/",
        "https://provider.example/a/../v1",
    ] {
        assert!(
            config(&entry(SOURCE, endpoint, "1.1.1.1")).is_err(),
            "{endpoint}"
        );
    }
    for ip in [
        "0.0.0.0",
        "10.2.3.4",
        "100.100.100.200",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.0.0.9",
        "192.0.2.1",
        "192.168.0.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "168.63.129.16",
        "::ffff:127.0.0.1",
    ] {
        assert!(config(&entry(SOURCE, ORIGIN, ip)).is_err(), "{ip}");
    }
}

#[test]
fn existing_loopback_fixture_still_has_a_strict_route() {
    let policy = OutboundPolicy::default();
    for endpoint in ["http://127.0.0.1:19999/v1", "http://[::1]:19999/v1"] {
        let local = policy.text_route(SOURCE, endpoint, true).unwrap();
        assert_eq!(local.direct_ipv4(), None);
        assert!(local.client(None).is_err());
        assert!(local.client(Some("http://proxy.example:19999/")).is_err());
        assert!(
            local
                .client(Some("http://test:fixture@127.0.0.1:1234/"))
                .is_ok()
        );
    }
    for invalid in [
        "http://example.invalid:19999/v1",
        "http://localhost:19999/v1",
        "http://user:pass@127.0.0.1:19999/v1",
        "http://127.0.0.1:19999/v1?route=other",
        "http://127.0.0.1:19999/v1#other",
        "http://127.0.0.1:19999/else",
        "http://127.0.0.1/v1",
    ] {
        assert!(
            policy.text_route(SOURCE, invalid, false).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn qualified_transport_requires_the_exact_pin_and_retains_the_source() {
    let policy = config(&entry(SOURCE, ORIGIN, "1.1.1.1"))
        .unwrap()
        .network
        .outbound_policy;
    let pin = Ipv4Addr::new(1, 1, 1, 1);
    let route = policy
        .qualified_text_route(SOURCE, ORIGIN, false, Some(pin))
        .unwrap();
    assert_eq!(route.source_id(), SOURCE);
    assert_eq!(route.endpoint(), ORIGIN);
    assert_eq!(route.direct_ipv4(), Some(pin));
    for stale_pin in [None, Some(Ipv4Addr::new(1, 0, 0, 1))] {
        assert_eq!(
            policy
                .qualified_text_route(SOURCE, ORIGIN, false, stale_pin)
                .err(),
            Some("outbound approval changed since qualification"),
        );
    }
    assert!(
        policy
            .qualified_text_route(Uuid::nil(), ORIGIN, false, Some(pin))
            .is_err()
    );
    assert!(
        policy
            .qualified_text_route(SOURCE, ORIGIN, true, Some(pin))
            .is_err()
    );

    let fixture = "http://127.0.0.1:19999/v1";
    let local = OutboundPolicy::default();
    assert!(
        local
            .qualified_text_route(SOURCE, fixture, true, None)
            .is_ok_and(|route| route.source_id() == SOURCE && route.proxied)
    );
    assert!(
        local
            .qualified_text_route(SOURCE, fixture, false, Some(pin))
            .is_err()
    );
    assert!(
        local
            .for_origin("https://relay.example")
            .unwrap()
            .qualified_text_route(SOURCE, fixture, true, None)
            .is_err()
    );
}

#[test]
fn hosted_https_never_uses_fixture_transport() {
    let endpoint = "http://127.0.0.1:19999/v1";
    let policy = OutboundPolicy::default();
    assert!(policy.text_route(SOURCE, endpoint, false).is_ok());
    let hosted = policy.clone().for_origin("https://relay.example").unwrap();
    assert!(hosted.text_route(SOURCE, endpoint, false).is_err());
    assert!(hosted.text_route(SOURCE, endpoint, true).is_err());
    assert!(policy.clone().for_origin("http://relay.example").is_err());
    assert!(policy.for_origin("https://relay.example/login").is_err());
}

#[tokio::test]
async fn resolver_has_one_address_and_no_fallback() {
    let address = "1.1.1.1:443".parse().unwrap();
    let resolver = PinnedDns(Some(("provider.example".into(), address)));
    let approved = resolver
        .resolve("provider.example".parse().unwrap())
        .await
        .unwrap();
    assert_eq!(approved.collect::<Vec<_>>(), [address]);
    assert!(
        resolver
            .resolve("elsewhere.example".parse().unwrap())
            .await
            .is_err()
    );
    assert!(
        PinnedDns(None)
            .resolve("localhost".parse().unwrap())
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires Bun; uses an isolated loopback TLS fixture"]
async fn qualified_client_verifies_tls_and_keeps_its_pin_after_failure() {
    use reqwest::Certificate;
    use serde_json::{Value, json};
    use std::{
        fs,
        future::{Future, ready},
        pin::Pin,
        process::{Child, Command},
    };
    use zenith_relay_core::{
        ProviderSource, WireApi,
        gateway::hosted::{
            ClaimError, HostedAttempt, HostedBodyBinding, HostedDispatchAuthority,
            HostedExecutionError, HostedTextRuntime,
        },
        observed_hosted_models,
    };

    struct Fixture(Child);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Authority;
    impl HostedDispatchAuthority for Authority {
        fn claim<'a>(
            &'a self,
            attempt: &'a HostedAttempt,
        ) -> Pin<Box<dyn Future<Output = Result<(), ClaimError>> + Send + 'a>> {
            Box::pin(ready(if attempt.attempt_id == "denied" {
                Err(ClaimError::Denied)
            } else {
                Ok(())
            }))
        }
    }

    let dir = fixture_files::private_root();
    let cert = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    fixture_files::self_signed_server_certificate("fixture.test", &cert, &key);
    let leaf = Certificate::from_pem(&fs::read(&cert).unwrap()).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let origin = format!("https://fixture.test:{}", address.port());
    // Only this test supplies a private CA and a loopback address to HTTPS.
    let client = https_client("fixture.test", address)
        .tls_certs_only([leaf.clone()])
        .build()
        .unwrap();
    let source = ProviderSource {
        id: "test-source".into(),
        name: "Fixture".into(),
        base_url: format!("{origin}/v1"),
        wire_api: WireApi::Responses,
        models: vec!["fixture-text".into()],
        api_key: "fixture-provider".into(),
        proxy_url: None,
    };
    let engine = HostedTextRuntime::new(source.clone(), client.clone()).unwrap();
    let execute = |id: &'static str| {
        let engine = &engine;
        let source = &source;
        async move {
            let body = serde_json::to_vec(&json!({
                "model":"fixture-text", "input":id, "max_output_tokens":8
            }))
            .unwrap();
            let attempt = HostedAttempt {
                workspace_id: "workspace".into(),
                key_id: "key".into(),
                request_id: id.into(),
                attempt_id: id.into(),
                source_id: source.id.clone(),
                model_id: "fixture-text".into(),
                wire_api: WireApi::Responses,
                provider_revision: Some(1),
                authority_revision: 1,
                tariff_revision: 1,
                bound_micro_usd: 100,
                body_binding: HostedBodyBinding::from_bytes(&body),
                max_input_bytes: 64,
                max_output_tokens: 8,
                gemini_cache: None,
            };
            engine
                .execute(
                    &attempt,
                    axum::http::Request::post("/v1/responses")
                        .body(body.as_slice())
                        .unwrap(),
                    &Authority,
                )
                .await
        }
    };
    assert!(execute("offline").await.is_err());

    let mut fixture = Fixture(
        Command::new("bun")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .arg("tests/fixtures/pinned-text.mjs")
            .arg(address.port().to_string())
            .arg(&cert)
            .arg(&key)
            .spawn()
            .unwrap(),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while tokio::net::TcpStream::connect(address).await.is_err() {
            assert!(fixture.0.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("HTTPS fixture ready");

    assert_eq!(
        observed_hosted_models(&client, &source).await.unwrap(),
        ["fixture-text"]
    );
    assert!(matches!(
        execute("denied").await,
        Err(HostedExecutionError::Claim(ClaimError::Denied))
    ));
    assert_eq!(execute("ready").await.unwrap().body["status"], "completed");
    assert!(matches!(
        execute("redirect").await,
        Err(HostedExecutionError::UpstreamStatus(307))
    ));
    let wrong_name = https_client("wrong.test", address)
        .tls_certs_only([leaf])
        .build()
        .unwrap();
    assert!(
        wrong_name
            .get(format!("https://wrong.test:{}/v1/models", address.port()))
            .send()
            .await
            .unwrap_err()
            .is_connect()
    );
    let stats = client.get(format!("{origin}/counts")).send().await.unwrap();
    assert_eq!(stats.remote_addr(), Some(address));
    assert_eq!(
        stats.json::<Value>().await.unwrap(),
        json!({"catalog":1, "responses":2, "unexpected":0})
    );
}
