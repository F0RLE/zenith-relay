use zenith_relay_hosted::config::{Config, validate_database_url};

const EXAMPLE: &str = include_str!("../config.example.toml");

#[test]
fn boolean_switches_apply_to_the_selected_installation_without_changing_registration() {
    use zenith_relay_core::providers::{chatgpt::OAuthClientKind, partner::Access};
    let config = format!(
        r#"{EXAMPLE}
[network.auth]
codex = false
devin = true
antigravity = false
[[network.partner_oauth]]
application = {{ provider = "devin", redirect_uri = "http://127.0.0.1:53218/callback", extra_usage_disabled = true }}
pins = {{ "api.devin.ai" = "1.1.1.1" }}
"#
    );
    let policy = Config::parse(&config).unwrap().network;
    assert!(!policy.auth.account(OAuthClientKind::Codex));
    assert!(policy.auth.account(OAuthClientKind::Siwc));
    assert!(policy.partner_oauth[0].application.access == Access::Hosted);
    let off = Config::parse(&config.replace("devin = true", "devin = false")).unwrap();
    assert!(off.network.partner_oauth[0].application.access == Access::Off);
    let legacy = Config::parse(&config.replace(
        "antigravity = false",
        "antigravity = true\nvertex = true\nopenrouter = true\nhuggingface = true",
    ))
    .unwrap();
    assert_eq!(legacy.network.partner_oauth.len(), 1);
    assert!(legacy.network.vertex_auth_ipv4.is_none());
    assert!(legacy.network.openrouter_auth_ipv4.is_none());
    assert!(legacy.network.huggingface_device.is_none());
    assert!(Config::parse(&config.replace("devin = true", "devin = 1")).is_err());
    assert!(Config::parse(&config.replace("codex = false", "codez = false")).is_err());
}

#[test]
fn applications_resolve_without_switches_and_cannot_escalate_a_login_only_entry() {
    use zenith_relay_core::providers::partner::Access;
    assert!(
        Config::parse(EXAMPLE)
            .unwrap()
            .network
            .partner_oauth
            .is_empty()
    );
    let parse =
        |entry: &str| Config::parse(&format!("{EXAMPLE}\n[[network.partner_oauth]]\n{entry}"));
    assert!(parse("application = { provider = 'kimi_ai' }").is_err());
    assert!(parse("application = { provider = 'kimi_ai', access = 'off' }").is_ok());
    let device = r#"
application = { provider = "kimi_ai", access = "sign_in", client_id = "fixture" }
pins = { "auth.kimi.ai" = "1.1.1.1" }
"#;
    assert!(parse(device).is_ok());
    let automatic = device.replace("access = \"sign_in\", ", "");
    let access = |text: &str| {
        parse(text).unwrap().network.partner_oauth[0]
            .application
            .access
    };
    assert!(access(&automatic) == Access::Hosted);
    assert!(
        access(&automatic.replace("client_id", "extra_usage_disabled = true, client_id"))
            == Access::Hosted
    );
    let hosted = device.replace("sign_in", "hosted");
    assert!(parse(&hosted).is_ok());
    assert!(access(&hosted) == Access::Hosted);
    assert!(parse(&hosted.replace("client_id", "extra_usage_disabled = true, client_id")).is_ok());
    assert!(parse(&device.replace("sign_in", "desktop")).is_err());
    assert!(parse(&device.replace("auth.kimi.ai", "auth.kimi.com")).is_err());
    assert!(parse(&device.replace("client_id", "client_secret")).is_err());
    let browser = r#"
application = { provider = "devin", access = "sign_in", redirect_uri = "http://127.0.0.1:53218/callback" }
pins = { "api.devin.ai" = "1.1.1.1" }
"#;
    assert!(parse(browser).is_ok());
    assert!(
        access("application = { provider = 'devin' }\npins = { 'api.devin.ai' = '1.1.1.1' }")
            == Access::Hosted
    );
    assert!(parse(&browser.replace("127.0.0.1", "example.invalid")).is_err());
    assert!(parse(&browser.replace("sign_in", "hosted")).is_ok());
}

#[test]
fn text_request_limits_are_separate_from_open_sockets_and_shared_permits() {
    let defaults = Config::parse(EXAMPLE).unwrap().server.text_request_limits;
    assert_eq!((defaults.per_worker, defaults.per_workspace), (None, None));
    for (worker, space, valid) in [
        (1, 1, true),
        (64, 20, true),
        (1024, 20, true),
        (1025, 20, false),
        (64, 21, true),
        (8, 9, false),
        (8, 0, false),
        (0, 1, false),
    ] {
        let text = EXAMPLE.replace(
            "[server]",
            &format!("[server]\ntext_request_limits = {{ per_worker = {worker}, per_workspace = {space} }}"),
        );
        assert_eq!(Config::parse(&text).is_ok(), valid, "{worker}/{space}");
    }
}

#[test]
fn automatic_limits_accept_only_unambiguous_bounded_overrides() {
    let parse = |fields: &str| Config::parse(&format!("{EXAMPLE}\n[server.limits]\n{fields}"));
    let config = parse(
        "max_concurrent_requests = 80\nmax_concurrent_per_workspace = 40\n\
         max_queue_requests = 48\nmax_queue_memory_mb = 256\nmax_queue_wait_seconds = 5\n\
         max_websocket_connections = 200\nmax_image_requests = 3\n\
         max_token_count_requests = 6\nmax_requests_per_second = 500",
    )
    .unwrap();
    let limits = config.server.text_request_limits;
    assert_eq!(
        (limits.per_worker, limits.per_workspace),
        (Some(80), Some(40))
    );
    assert_eq!(limits.max_requests_per_second, Some(500));
    assert!(parse("max_concurrent_requests = 1").is_ok());
    for invalid in [
        "max_queue_requests = 0",
        "max_queue_memory_mb = 1025",
        "max_queue_wait_seconds = 31",
        "max_websocket_connections = 2049",
        "max_image_requests = -1",
        "max_token_count_requests = 0",
        "max_requests_per_second = 0",
        "max_concurrent_per_workspace = 2\nmax_concurrent_requests = 1",
        "per_worker = 2\nmax_concurrent_requests = 3",
        "max_request_per_second = 4",
    ] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
    let auto = Config::parse(EXAMPLE).unwrap();
    assert!((2..=8).contains(&auto.database.max_connections));
    let manual = EXAMPLE.replace("# max_connections = 4", "max_connections = 24");
    assert_eq!(Config::parse(&manual).unwrap().database.max_connections, 24);
}

#[test]
fn text_drain_defaults_and_has_bounded_overrides() {
    let field = "text_drain_seconds = 180";
    assert!(EXAMPLE.contains(field));
    assert_eq!(
        Config::parse(&EXAMPLE.replace(field, ""))
            .unwrap()
            .server
            .text_drain_seconds,
        180
    );
    let settings = |seconds| EXAMPLE.replace(field, &format!("text_drain_seconds = {seconds}"));
    for seconds in [5, 3600] {
        assert_eq!(
            Config::parse(&settings(seconds))
                .unwrap()
                .server
                .text_drain_seconds,
            seconds
        );
    }
    for seconds in [0, 4, 3601] {
        assert!(Config::parse(&settings(seconds)).is_err());
    }
}

#[test]
fn landing_activity_requires_explicit_opt_in() {
    assert!(!Config::parse(EXAMPLE).unwrap().server.landing_activity);
    let with =
        |value: &str| EXAMPLE.replace("[server]", &format!("[server]\nlanding_activity={value}"));
    for (value, enabled) in [("true", true), ("false", false)] {
        assert_eq!(
            Config::parse(&with(value)).unwrap().server.landing_activity,
            enabled
        );
    }
    assert!(Config::parse(&with("'true'")).is_err());
}

#[test]
fn catalog_refresh_requires_https_and_can_be_restricted() {
    let example = Config::parse(EXAMPLE).unwrap();
    assert!(example.server.catalog_refresh_sources.is_empty());
    assert!(!example.server.source_balance_refresh);
    let balances = |s: &str| s.replace("[server]", "[server]\nsource_balance_refresh=true");
    assert!(Config::parse(&balances(EXAMPLE)).is_err());
    let src = "7a45d6d6-f58e-4f3f-8fc8-f91b2d16559f";
    let config = EXAMPLE.replace(
        "[server]",
        &format!("[server]\ncatalog_refresh_sources=['{src}']"),
    );
    assert!(Config::parse(&config).is_err());
    let enabled = config.replace("[server]", "[server]\nsource_catalog_refresh=true");
    assert!(Config::parse(&enabled).is_err());
    let https = enabled.replace("http://localhost:1443", "https://localhost:1443");
    assert!(
        Config::parse(&balances(&https))
            .unwrap()
            .server
            .source_balance_refresh
    );
    let automatic = https.replace(&format!("catalog_refresh_sources=['{src}']"), "");
    let automatic = Config::parse(&automatic).unwrap();
    assert!(automatic.server.source_catalog_refresh);
    assert!(automatic.server.catalog_refresh_sources.is_empty());
    let previous = https.replace("source_catalog_refresh=true", "web_model_checks=true");
    assert!(
        Config::parse(&previous)
            .unwrap()
            .server
            .source_catalog_refresh
    );
    assert_eq!(
        Config::parse(&https)
            .unwrap()
            .server
            .catalog_refresh_sources
            .len(),
        1
    );
    for invalid in [
        format!("'{src}','{src}'"),
        "'00000000-0000-0000-0000-000000000000'".into(),
    ] {
        assert!(Config::parse(&https.replace(&format!("'{src}'"), &invalid)).is_err());
    }
}

#[test]
fn customer_authority_and_endpoints_are_operator_pinned() {
    let section = "[customer_oidc]\nid='af47d252-403b-4ed8-9845-ac609c278730'\nissuer='https://id.example'\nclient_id='fixture'\n\
        authorization_endpoint='https://id.example/auth'\ntoken_endpoint='https://id.example/token'\njwks_uri='https://id.example/keys'";
    let valid = format!("{EXAMPLE}\n{section}");
    assert!(Config::parse(&valid).is_ok());
    for (original, replacement) in [
        ("https://id.example/token", "https://other.example/token"),
        ("https://id.example/token", "https://id.example/token?x=1"),
        ("https://id.example/keys", "https://name@id.example/keys"),
        (
            "https://id.example/keys",
            "https://id.example/keys#fragment",
        ),
        ("https://id.example/", "http://id.example/"),
        ("https://id.example/token", "https://id.example/auth"),
        ("client_id='fixture'", "client_id=''"),
    ] {
        assert!(Config::parse(&valid.replace(original, replacement)).is_err());
    }
    let loopback = valid.replace("https://id.example", "http://127.0.0.1:9901");
    assert!(Config::parse(&loopback).is_ok());
    assert!(
        Config::parse(&loopback.replace("http://localhost:1443", "https://localhost")).is_err()
    );
}

#[test]
fn shipped_example_can_enable_customer_email_on_https() {
    let email = EXAMPLE
        .lines()
        .skip_while(|line| *line != "# [customer_oidc]")
        .take_while(|line| !line.is_empty())
        .map(|line| line.strip_prefix("# ").unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let config = EXAMPLE
        .replace("http://localhost:1443", "https://relay.example.org")
        .replace(
            "admin_rp_id = \"localhost\"",
            "admin_rp_id = \"relay.example.org\"",
        );
    let configured = Config::parse(&format!("{config}\n{email}")).unwrap();
    let oidc = configured.customer_oidc.unwrap();
    assert!(oidc.show_as_email);
    assert_eq!(
        oidc.password_reset_url.as_deref(),
        Some("https://identity.example.org/reset-password")
    );
    for url in [
        "http://identity.example.org/reset-password",
        "https://unrelated.example.org/reset-password",
        "https://alice@identity.example.org/reset-password",
        "https://identity.example.org/reset-password?user=alice",
        "https://identity.example.org/reset-password#change",
    ] {
        assert!(
            Config::parse(&format!(
                "{config}\n{}",
                email.replace("https://identity.example.org/reset-password", url)
            ))
            .is_err()
        );
    }
    assert!(
        Config::parse(&format!(
            "{config}\n{}",
            email.replace("show_as_email = true", "show_as_email = false")
        ))
        .is_err()
    );
    assert!(Config::parse(EXAMPLE).unwrap().customer_oidc.is_none());
}

#[test]
fn customer_federation_requires_https_and_separate_client_registrations() {
    let section = r#"
[customer_federation]
id = "af47d252-403b-4ed8-9845-ac609c278730"
[customer_federation.google]
client_id = "fixture.apps.googleusercontent.com"
[customer_federation.telegram]
client_id = "70123"
"#;
    let config = format!("{EXAMPLE}\n{section}");
    assert!(
        Config::parse(&config).is_err(),
        "HTTP cannot issue named login cookies"
    );
    let config = config.replace("http://localhost:1443", "https://localhost:1443");
    assert!(
        Config::parse(&config)
            .unwrap()
            .customer_federation
            .is_some()
    );
    for invalid in [
        config.replace("70123", "070123"),
        config.replace("fixture.apps.googleusercontent.com", "fixture.example"),
        config.replace(
            "af47d252-403b-4ed8-9845-ac609c278730",
            "00000000-0000-0000-0000-000000000000",
        ),
        format!("{config}\n[owner_oidc.telegram]\nclient_id='70123'"),
        format!("{config}\n[owner_oidc.google]\nclient_id='fixture.apps.googleusercontent.com'"),
    ] {
        assert!(Config::parse(&invalid).is_err());
    }
    let legacy = r#"
[customer_oidc]
id = "af47d252-403b-4ed8-9845-ac609c278730"
issuer = "https://identity.example"
client_id = "legacy"
authorization_endpoint = "https://identity.example/authorize"
token_endpoint = "https://identity.example/token"
jwks_uri = "https://identity.example/jwks"
"#;
    assert!(Config::parse(&format!("{config}\n{legacy}")).is_ok());
    assert!(
        Config::parse(&format!(
            "{config}\n{}",
            legacy.replace("af47d252", "7148d64c")
        ))
        .is_err()
    );
}

#[test]
fn example_is_closed_loopback_and_config_cannot_open_service() {
    let c = Config::parse(EXAMPLE).unwrap();
    assert!(c.server.bind.ip().is_loopback());
    assert_eq!(c.branding.name, "Relay");
    for (before, after) in [
        ("bind = \"127.0.0.1", "bind = \"0.0.0.0"),
        ("http://localhost:1443", "http://example.org"),
        ("http://localhost:1443", "https://user@example.org"),
        ("http://localhost:1443", "https://example.org/path"),
        (
            "admin_rp_id = \"localhost\"",
            "admin_rp_id = \"another.example\"",
        ),
        ("# max_connections = 4", "max_connections = 0"),
        ("lock_timeout_ms = 1000", "lock_timeout_ms = 6000"),
        ("[database]", "[database]\nurl = \"not-a-secret\""),
        ("name = \"Relay\"", "name = \"   \""),
        ("[server]", "[server]\nmode = \"live\""),
    ] {
        assert!(EXAMPLE.contains(before), "missing fixture value: {before}");
        assert!(
            Config::parse(&EXAMPLE.replace(before, after)).is_err(),
            "{after}"
        );
    }
}

#[test]
fn database_urls_cannot_override_identity_or_downgrade_remote_tls() {
    assert!(validate_database_url("postgres://reader@localhost/relay?sslmode=disable").is_ok());
    assert!(
        validate_database_url("postgres://reader@db.example/relay?sslmode=verify-full").is_ok()
    );
    for dsn in [
        "postgres://db.example/relay?sslmode=verify-full",
        "postgres://reader@localhost/relay?host=db.example",
        "postgres://reader@db.example/relay",
        "postgres://reader@db.example/relay?sslmode=verify-full&sslmode=disable",
        "http://reader@localhost/relay",
    ] {
        assert!(validate_database_url(dsn).is_err());
    }
}

#[test]
fn policy_links_are_optional_public_destinations_only() {
    assert!(Config::parse(EXAMPLE).unwrap().policies.is_empty());
    let with = |value: &str| Config::parse(&format!("{EXAMPLE}\nprivacy = {value:?}"));
    let c = with("https://policy.example").unwrap();
    assert_eq!(
        c.policies.privacy.as_deref(),
        Some("https://policy.example/")
    );
    for value in [
        "http://policy.example/",
        "https://fixture@policy.example/privacy",
        "https://policy.example/policy?private=value",
        "https://policy.example/#section",
        "data:text/html,example",
        "//policy.example/privacy",
    ] {
        assert!(with(value).is_err());
    }
    assert!(Config::parse(&format!("{EXAMPLE}\napi_key = 'invalid-field'")).is_err());
}

#[test]
fn only_named_public_policy_texts_are_accepted_and_never_inlined_in_links() {
    let with = |entry: &str| Config::parse(&format!("{EXAMPLE}\n[policies.documents]\n{entry}"));
    let config = with("terms = 'One'\nrefunds = 'Two'\nprivacy = \"Three\\nFour\"").unwrap();
    assert!(!config.policies.is_empty());
    assert_eq!(
        serde_json::to_value(config.policies).unwrap(),
        serde_json::json!({})
    );
    for invalid in [
        "support = 'Help'",
        "copy = 'Other'",
        "privacy = '   '",
        "terms = \"Test\\u0000\"",
        "refunds = 1",
    ] {
        assert!(with(invalid).is_err());
    }
}

#[test]
fn public_price_comparisons_require_a_model_exact_rates_and_a_source() {
    let settings = r#"
[public_pricing]
enabled = true
[public_pricing.official."provider/fixture-text"]
input = "0.300000000001"
output = "10"
source = "https://prices.example.org/text"
expires_at_s = 1800000000
"#;
    assert!(Config::parse(&format!("{EXAMPLE}\n{settings}")).is_ok());
    let with_bands =
        |bands: &str| Config::parse(&format!("{EXAMPLE}\n{settings}\nbands = [{bands}]"));
    let band = r#"{after = 97531, input = "1", output = "20"}"#;
    assert!(with_bands(band).is_ok());
    assert!(with_bands(&format!("{band}, {band}")).is_err());
    assert!(with_bands(&band.replace("97531", "0")).is_err());
    assert!(with_bands(&band.replace("\"20\"", "\"1000000000000\"")).is_err());
    assert!(with_bands(r#"{after = 97531, input = "1"}"#).is_err());
    for (before, after) in [
        ("provider/fixture-text", "invalid model"),
        ("\"0.300000000001\"", "0.3"),
        ("\"0.300000000001\"", "\"0.3000000000001\""),
        ("\"10\"", "\"1000000000000\""),
        ("/text\"", "/text?private=value\""),
        ("1800000000", "0"),
    ] {
        assert!(Config::parse(&format!("{EXAMPLE}\n{}", settings.replace(before, after))).is_err());
    }
}

#[test]
fn capture_requires_all_caps_and_rejects_invalid_configured_values() {
    let parse =
        |settings: &str| Config::parse(&format!("{EXAMPLE}\n[diagnostics.capture]\n{settings}"));
    assert!(
        Config::parse(EXAMPLE)
            .unwrap()
            .diagnostics
            .limits()
            .is_none()
    );
    for incomplete in [
        "max_bytes=4096\nmax_events_per_second=10",
        "max_events=20\nmax_events_per_second=10",
        "max_events=20\nmax_bytes=4096",
    ] {
        assert!(parse(incomplete).unwrap().diagnostics.limits().is_none());
    }
    let caps = parse("max_events=20\nmax_bytes=4096\nmax_events_per_second=10")
        .unwrap()
        .diagnostics
        .limits()
        .unwrap();
    assert_eq!((caps.default_seconds, caps.max_seconds), (600, 1800));
    for invalid in [
        "max_events=0",
        "max_events=129",
        "max_bytes=127",
        "max_bytes=32769",
        "max_events_per_second=17",
        "max_seconds=1801",
        "max_seconds=300",
        "default_seconds=0",
        "max_events=1.5",
        "include_body=true",
    ] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
}
