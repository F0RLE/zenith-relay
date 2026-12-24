use super::*;
use crate::providers::auth_fixture;
use serde_json::{Value, json};

mod contract;
mod grok;
mod identity;
#[path = "../../test_support/partner_device.rs"]
mod partner_device;
mod reissue;

pub(crate) async fn muse_fixture(http: &reqwest::Client) -> (Application, StoredGrant) {
    let app = app(Provider::MuseCode, Access::Desktop);
    let grant = exchange::complete(
        &app,
        http,
        "source",
        tokens(app.provider, "dca:fixture-parent"),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    (app, grant)
}

fn tokens(p: Provider, access: &str) -> exchange::Tokens {
    let body = json!({"access_token":access,"expires_in":300,"refresh_token":"original-refresh"});
    exchange::tokens(
        &app(p, Access::Desktop),
        body.to_string().as_bytes(),
        crate::unix_time_ms(),
        false,
    )
    .unwrap()
}

fn app(provider: Provider, access: Access) -> Application {
    Application {
        provider,
        access,
        client_id: if provider == Provider::Devin {
            String::new()
        } else {
            "fixture-app".into()
        },
        redirect_uri: provider
            .browser()
            .then(|| "http://127.0.0.1:18760/callback".into()),
        extra_usage_disabled: true,
        verify_account: Some(false),
        login_mode: LoginMode::Standard,
    }
}

#[test]
fn only_valid_inference_applications_get_their_own_audience() {
    for provider in Provider::ALL {
        assert!(
            app(provider, Access::Off)
                .descriptor(Access::Desktop)
                .is_none()
        );
        assert!(
            app(provider, Access::SignIn)
                .descriptor(Access::Desktop)
                .is_some()
        );
        let mut application = app(provider, Access::Desktop);
        assert!(application.validate(Access::Hosted).is_err());
        assert_eq!(
            application.validate(Access::Desktop).is_ok(),
            provider.route().is_some()
        );
        application.extra_usage_disabled = false;
        assert!(application.validate(Access::Desktop).is_ok());
    }
}

#[tokio::test]
async fn claude_pkce_uses_the_verified_workspace_and_never_an_api_key_header() {
    let app = app(Provider::Claude, Access::Desktop);
    let (http, peer) = auth_fixture::peer(vec![
        ("platform.claude.com", "POST /v1/oauth/token", 200, json!({
            "access_token":"fixture-access", "refresh_token":"fixture-refresh", "expires_in":3600
        })),
        ("api.anthropic.com", "GET /api/oauth/profile", 200, json!({
            "organization":{"uuid":"workspace","name":"Private organization",
                "organization_type":"fixture","rate_limit_tier":"example-tier"},
            "account":{"uuid":"user","name":"Private name","email":"private@example.test","private":"discard_me"}
        })),
    ]).await;
    let (mut login, challenge) = Login::start(app.clone(), Access::Desktop, "source", &http)
        .await
        .unwrap();
    let Challenge::Browser {
        authorization_url,
        attempt_id,
        ..
    } = challenge
    else {
        panic!()
    };
    let url = url::Url::parse(&authorization_url).unwrap();
    let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
    let callback = format!("http://127.0.0.1:18760/callback?code=one&state={state}");
    let Progress::Authorized(grant) = login
        .advance(&attempt_id, &app, Some(&callback), &http)
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(
        login
            .advance(&attempt_id, &app, Some(&callback), &http)
            .await
            .is_err()
    );
    let requests = peer.await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["client_id"], "fixture-app");
    assert_eq!(body["code"], "one");
    assert_eq!(body["state"], state.as_ref());
    assert!(!authorization_url.contains(body["code_verifier"].as_str().unwrap()));
    let token = grant.token("source", &app).unwrap();
    let encoded = grant.encode().unwrap();
    let private: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(private["profile"]["workspace"], "workspace");
    assert_eq!(private["profile"]["subject"], "user");
    assert_eq!(private["profile"]["name"], "Private name");
    assert_eq!(private["profile"]["organization"], "Private organization");
    assert_eq!(private["profile"]["email"], "private@example.test");
    assert_eq!(private["profile"]["rate_limit_tier"], "example-tier");
    assert!(!encoded.contains("discard_me"));
    let reopened =
        StoredGrant::read(app.provider, "source", grant.expires_at_ms(), &encoded).unwrap();
    let info = serde_json::to_value(reopened.info()).unwrap();
    assert_eq!(
        info,
        json!({
            "renewable":true, "canReauthorize":true, "expiresAtMs":grant.expires_at_ms(),
            "renewalState":"current", "requiresSignIn":false,
            "refreshAfterMs":grant.expires_at_ms() - 60_000,
            "observedAtMs":private["profile"]["observed_at_ms"]
        })
    );
    assert!(info["observedAtMs"].as_u64().unwrap() > 0);
    let (name, value) =
        crate::source_api_key_header_for("https://api.anthropic.com/v1", WireApi::Messages, token)
            .unwrap();
    assert_eq!(name, "authorization");
    assert_eq!(value, "Bearer fixture-access");
    assert!(
        crate::source_api_key_header_for("https://bad.invalid/v1", WireApi::Messages, token)
            .is_err()
    );
    assert!(grant.token("other", &app).is_none());
    let mut changed = app.clone();
    changed.access = Access::Hosted;
    assert!(grant.token("source", &changed).is_none());
    changed.access = Access::Desktop;
    changed.client_id = "another".into();
    assert!(grant.token("source", &changed).is_none());
}

#[tokio::test]
async fn devin_headless_uses_one_bound_code_without_a_listener() -> Result<()> {
    let mut config: Application = serde_json::from_value(json!({
        "provider":"devin", "login_mode":"devin_headless", "access":"sign_in"
    }))
    .unwrap();
    config.resolve(Access::Hosted).unwrap();
    assert_eq!(
        config.descriptor(Access::Hosted).unwrap().sign_in_flow,
        AccountSignInFlow::HeadlessPkce
    );
    let (http, peer) = auth_fixture::peer(vec![
        (
            "api.devin.ai",
            "POST /auth/cli/token",
            200,
            json!({"token":"fixture"}),
        ),
        (
            "api.devin.ai",
            "GET /v3/self",
            200,
            json!({"user_id":"verified"}),
        ),
    ])
    .await;
    for input in [
        "code=one",
        "code=one&state=wrong",
        "code=eyJfixture&state={state}",
        "code=one&state={state}",
    ] {
        let (mut login, challenge) = Login::start(config.clone(), Access::Hosted, "test", &http)
            .await
            .unwrap();
        let Challenge::Headless {
            authorization_url,
            attempt_id,
            ..
        } = challenge
        else {
            return Err("expected authorization URL");
        };
        assert!(login.browser_callback().is_none());
        let url = url::Url::parse(&authorization_url).unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(params["cli_pkce_marker"], "1");
        assert_eq!(params["code_challenge_method"], "S256");
        assert!(!params.contains_key("redirect_uri"));
        let returned = input.replace("{state}", &params["state"]);
        let result = login
            .advance(&attempt_id, &config, Some(&returned), &http)
            .await;
        assert_eq!(
            matches!(result, Ok(Progress::Verified)),
            input == "code=one&state={state}"
        );
        assert!(
            login
                .advance(&attempt_id, &config, Some(&returned), &http)
                .await
                .is_err()
        );
    }
    let calls = peer.await.unwrap();
    let request: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(request["code"], "one");
    assert!(request["code_verifier"].as_str().unwrap().len() >= 43);
    Ok(())
}

#[test]
fn extended_claude_consent_is_explicit_and_never_renews_key_creation() {
    let mut config = app(Provider::Claude, Access::Desktop);
    assert_eq!(config.scope(), "user:profile user:inference");
    for mode in [LoginMode::ClaudeCode, LoginMode::ClaudeCodeWithKey] {
        config.login_mode = mode;
        config.validate(Access::Desktop).unwrap();
        let (_, url) = browser::Pending::start(&config).unwrap();
        let url = url::Url::parse(&url).unwrap();
        let scope = url.query_pairs().find(|(key, _)| key == "scope").unwrap().1;
        assert_eq!(
            scope.contains("org:create_api_key"),
            mode == LoginMode::ClaudeCodeWithKey
        );
        assert!(scope.contains("user:sessions:claude_code user:mcp_servers user:file_upload"));
        assert!(!config.renewal_scope().contains("org:create_api_key"));
        let mut other = config.clone();
        other.access = Access::SignIn;
        assert!(other.validate(Access::Desktop).is_err());
        other.provider = Provider::Antigravity;
        other.access = Access::Desktop;
        assert!(other.validate(Access::Desktop).is_err());
    }
}

#[tokio::test]
async fn changing_claude_configuration_cannot_expand_a_saved_grant() {
    let mut configured = app(Provider::Claude, Access::Desktop);
    configured.login_mode = LoginMode::ClaudeCodeWithKey;
    let standard = Provider::Claude.scope();
    let extended = configured.renewal_scope();
    for (mode, returned, next_scope) in [
        (LoginMode::Standard, None, standard),
        (LoginMode::ClaudeCodeWithKey, None, extended),
        (LoginMode::ClaudeCodeWithKey, Some(extended), extended),
        (LoginMode::ClaudeCodeWithKey, Some(standard), standard),
    ] {
        let mut consent = configured.clone();
        consent.login_mode = mode;
        let mut reply = json!({
            "access_token":"access", "refresh_token":"original-refresh", "expires_in":300
        });
        if let Some(scope) = returned {
            reply["scope"] = json!(scope);
        }
        let tokens = exchange::tokens(
            &consent,
            reply.to_string().as_bytes(),
            crate::unix_time_ms(),
            false,
        )
        .unwrap();
        let issued =
            StoredGrant::issue(&consent, "test", Some(&["user", "org"]), tokens, None).unwrap();
        let mut saved = StoredGrant::read(
            Provider::Claude,
            "test",
            issued.expires_at_ms(),
            &issued.encode().unwrap(),
        )
        .unwrap();
        saved.begin_renewal(&configured).unwrap();
        let (http, peer) = auth_fixture::peer(vec![
            (
                "platform.claude.com",
                "POST /v1/oauth/token",
                200,
                json!({"access_token":"rotated","expires_in":3600}),
            ),
            (
                "api.anthropic.com",
                "GET /api/oauth/profile",
                200,
                json!({"account":{"uuid":"user"},"organization":{"uuid":"org"}}),
            ),
        ])
        .await;
        saved.renew(&configured, &http).await.unwrap();
        let payload: Value = serde_json::from_slice(&peer.await.unwrap()[0].body).unwrap();
        assert_eq!(payload["scope"], next_scope);
    }
}

#[tokio::test]
async fn devin_login_binds_the_verified_session_and_disabling_keeps_the_slot() {
    let mut app: Application = serde_json::from_value(json!({
        "provider":"devin", "extra_usage_disabled":true
    }))
    .unwrap();
    app.resolve(Access::Desktop).unwrap();
    let (http, peer) = auth_fixture::peer(vec![
        (
            "api.devin.ai",
            "POST /auth/cli/token",
            200,
            json!({"token":"eyJfixture"}),
        ),
        (
            "api.devin.ai",
            "GET /v3/self",
            200,
            json!({"user_id":"user","org_id":"org","user_name":"fixture\ninvalid"}),
        ),
    ])
    .await;
    let (mut login, challenge) = Login::start(app.clone(), Access::Desktop, "slot", &http)
        .await
        .unwrap();
    let Challenge::Browser {
        authorization_url,
        attempt_id,
        ..
    } = challenge
    else {
        panic!()
    };
    let url = url::Url::parse(&authorization_url).unwrap();
    let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
    assert!(!url.query_pairs().any(|(k, _)| k == "client_id"));
    let callback = format!("http://127.0.0.1:53218/callback?code=one&state={state}");
    let Progress::Authorized(grant) = login
        .advance(&attempt_id, &app, Some(&callback), &http)
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(!grant.can_renew());
    assert_eq!(peer.await.unwrap().len(), 2);
    let sealed = grant.encode().unwrap();
    assert!(!sealed.contains("invalid"));
    let info = serde_json::to_value(grant.info()).unwrap();
    assert_eq!(info["renewable"], false);
    assert_eq!(info["canReauthorize"], true);
    assert!(info.get("subscriptionActive").is_none());
    app.access = Access::Off;
    assert!(grant.token("slot", &app).is_none());
    app.access = Access::Desktop;
    let restored = StoredGrant::read(app.provider, "slot", grant.expires_at_ms(), &sealed).unwrap();
    assert_eq!(
        bearer(restored.token("slot", &app).unwrap()),
        Some((Provider::Devin, "devin-session-token$eyJfixture"))
    );
}

#[tokio::test]
async fn verification_never_stores_inference_and_consumes_bad_callbacks() {
    let app = app(Provider::Devin, Access::SignIn);
    let (http, peer) = auth_fixture::peer(vec![
        (
            "api.devin.ai",
            "POST /auth/cli/token",
            200,
            json!({"token":"eyJfixture"}),
        ),
        (
            "api.devin.ai",
            "GET /v3/self",
            200,
            json!({"user_id":"verified"}),
        ),
    ])
    .await;
    for mode in ["state", "origin", "duplicate", "denied", "good"] {
        let (mut login, challenge) = Login::start(app.clone(), Access::Hosted, "verify", &http)
            .await
            .unwrap();
        let Challenge::Browser {
            attempt_id,
            authorization_url,
            ..
        } = challenge
        else {
            panic!()
        };
        let url = url::Url::parse(&authorization_url).unwrap();
        let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
        let callback = format!("http://127.0.0.1:18760/callback?state={state}&code=one");
        let supplied = match mode {
            "origin" => callback.replace("127.0.0.1", "localhost"),
            "state" => callback.replace(state.as_ref(), "wrong"),
            "duplicate" => format!("{callback}&code=two"),
            "denied" => {
                callback.replace("code=one", "error=access_denied&error_description=private")
            }
            _ => callback.clone(),
        };
        let result = login
            .advance(&attempt_id, &app, Some(&supplied), &http)
            .await;
        assert_eq!(matches!(result, Ok(Progress::Verified)), mode == "good");
        if mode == "denied" {
            assert_eq!(result.err(), Some("provider authorization declined"));
        }
        assert!(
            login
                .advance(&attempt_id, &app, Some(&callback), &http)
                .await
                .is_err()
        );
    }
    let sent = peer.await.unwrap();
    assert!(
        sent[1]
            .headers
            .contains("Bearer devin-session-token$eyJfixture")
    );
}

#[tokio::test]
async fn device_grants_separate_verification_from_saving_and_reopen_under_the_same_issuer() {
    use std::time::Duration;

    async fn check(provider: Provider, audience: Access) {
        let (steps, token) =
            partner_device::transcript(provider, audience != Access::SignIn, crate::unix_time_ms());
        let (http, peer) = auth_fixture::peer(steps).await;
        let app = app(provider, audience);
        let host = if audience == Access::SignIn {
            Access::Hosted
        } else {
            audience
        };
        let (mut login, challenge) = Login::start(app.clone(), host, "verify", &http)
            .await
            .unwrap();
        let Challenge::Device { challenge } = challenge else {
            panic!()
        };
        let id = &challenge.attempt_id;
        assert!(matches!(
            login.advance(id, &app, None, &http).await,
            Ok(Progress::Wait(_))
        ));
        tokio::time::sleep(Duration::from_secs(challenge.poll_after_seconds)).await;
        let completed = login.advance(id, &app, None, &http).await.unwrap();
        if audience == Access::SignIn {
            assert!(matches!(completed, Progress::Verified));
        } else {
            let Progress::Authorized(grant) = completed else {
                panic!("expected a saved grant")
            };
            let encoded = grant.encode().unwrap();
            let saved =
                StoredGrant::read(provider, "verify", grant.expires_at_ms(), &encoded).unwrap();
            let (_, credential) = bearer(saved.token("verify", &app).unwrap()).unwrap();
            assert_eq!(
                credential,
                if provider.secondary() { "child" } else { token }
            );
            assert_eq!(saved.can_renew(), provider.renewable());
            assert_eq!(encoded.contains("private-refresh"), !provider.secondary());
            assert!(!json!(saved.info()).to_string().contains(token));
            assert!(!encoded.contains("issuer-secret"));
            assert!(saved.token("foreign", &app).is_none());
            let mut wrong_host = app.clone();
            wrong_host.access = if audience == Access::Desktop {
                Access::Hosted
            } else {
                Access::Desktop
            };
            assert!(saved.token("verify", &wrong_host).is_none());
        }
        assert!(login.advance(id, &app, None, &http).await.is_err());
        let requests = peer.await.unwrap();
        let has = |request: &auth_fixture::Request, line: &str| {
            request
                .headers
                .lines()
                .any(|header| header.eq_ignore_ascii_case(line))
        };
        let user_agent = |request: &auth_fixture::Request, prefix: &str| {
            request.headers.lines().any(|header| {
                header
                    .to_ascii_lowercase()
                    .starts_with(&format!("user-agent: {}", prefix.to_ascii_lowercase()))
            })
        };
        for request in &requests {
            if request.headers.starts_with("POST ")
                && !request.headers.starts_with("POST /muse-code/key")
            {
                assert_eq!(request.form()["client_id"], app.client_id);
            }
            match provider {
                Provider::GrokBuild => {
                    assert!(user_agent(
                        request,
                        "grok-pager/1.0.116 grok-shell/1.0.116 ("
                    ));
                    assert!(has(request, "x-xai-token-auth: xai-grok-cli"));
                    assert!(has(request, "x-grok-client-version: 1.0.116"));
                    assert!(has(request, "x-grok-client-identifier: grok-pager"));
                    assert!(has(request, "x-grok-client-mode: interactive"));
                    assert!(has(
                        request,
                        "x-authenticateresponse: authenticate-response"
                    ));
                }
                Provider::Copilot => {
                    assert!(user_agent(request, "copilot/1.0.129 ("));
                    assert!(has(request, "editor-version: copilot-cli/1.0.129"));
                    assert!(has(request, "copilot-integration-id: copilot-sdk"));
                    assert!(has(request, "x-github-api-version: 2026-09-21"));
                }
                Provider::MuseCode => {
                    assert!(has(request, "user-agent: muse-code/1.5.1"));
                    assert!(has(request, "x-api-version: 1.0.0"));
                }
                Provider::KimiAi | Provider::KimiCom => {
                    assert!(has(request, "user-agent: kimi-code-cli/2.10.1"));
                    assert!(has(request, "x-msh-platform: kimi_code_cli"));
                    assert!(has(request, "x-msh-version: 2.10.1"));
                    assert!(
                        request
                            .headers
                            .lines()
                            .any(|header| header.starts_with("x-msh-device-id: "))
                    );
                }
                _ => unreachable!(),
            }
        }
    }

    for audience in [Access::SignIn, Access::Hosted, Access::Desktop] {
        tokio::join!(
            check(Provider::GrokBuild, audience),
            check(Provider::Copilot, audience),
            check(Provider::MuseCode, audience),
            check(Provider::KimiAi, audience),
            check(Provider::KimiCom, audience)
        );
    }
}

#[tokio::test]
async fn oidc_discovery_cannot_redirect_device_or_refresh_tokens() {
    let host = "auth.x.ai";
    for other in [
        "https://auth.x.ai.invalid/token",
        "https://auth.x.ai/token?next=elsewhere",
    ] {
        let (http, peer) = auth_fixture::peer(vec![
            (host, "GET /.well-known/openid-configuration", 200, json!({
                "issuer":"https://auth.x.ai", "device_authorization_endpoint":"https://auth.x.ai/device",
                "token_endpoint":other
            })),
        ]).await;
        assert!(
            exchange::device_endpoints(&app(Provider::GrokBuild, Access::Desktop), &http)
                .await
                .is_err()
        );
        assert_eq!(peer.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_rotating_grant_is_fenced_on_disk_before_exchange_and_reopens_in_its_own_audience() {
    let provider = Provider::KimiAi;
    let app = app(provider, Access::Desktop);
    let mut old =
        StoredGrant::issue(&app, "source", None, tokens(provider, "access"), None).unwrap();
    let expiry = old.expires_at_ms();
    let marker = old.begin_renewal(&app).unwrap();
    let mut reopened = StoredGrant::read(provider, "source", expiry, &marker).unwrap();
    assert_eq!(json!(reopened.info())["renewalState"], "unconfirmed");
    assert_eq!(json!(reopened.info())["requiresSignIn"], true);
    assert!(reopened.token("source", &app).is_none());
    assert!(reopened.begin_renewal(&app).is_err());
    let (http, peer) = auth_fixture::peer(vec![(
        "auth.kimi.ai",
        "POST /api/oauth/token",
        200,
        json!({
            "access_token":"new-access","refresh_token":"rotated","expires_in":7200
        }),
    )])
    .await;
    let disk = StoredGrant::read(provider, "source", expiry, &marker).unwrap();
    assert_eq!(
        disk.renew(&app, &http).await.err(),
        Some(RenewalError::Rejected)
    );
    let renewed = old.renew(&app, &http).await.unwrap();
    assert!(renewed.completes_renewal(&reopened));
    assert!(!renewed.same_principal(&reopened));
    assert!(
        renewed
            .token("source", &app)
            .unwrap()
            .ends_with(":new-access")
    );
    assert!(!renewed.encode().unwrap().contains("original-refresh"));
    assert_eq!(
        peer.await.unwrap()[0].form()["refresh_token"],
        "original-refresh"
    );
}

#[tokio::test]
async fn only_a_proven_unsent_refresh_can_release_its_claim() {
    use RenewalError::{NotSent, Rejected, Unconfirmed};
    let config = app(Provider::KimiCom, Access::Desktop);
    let claim = || {
        let mut grant = StoredGrant::issue(
            &config,
            "source",
            None,
            tokens(config.provider, "access"),
            None,
        )
        .unwrap();
        grant.begin_renewal(&config).unwrap();
        grant
    };
    // A real, local proxy rejection occurs before TLS to the issuer.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let http = http_client(Some(&proxy)).unwrap();
    let tunnel = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut io, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            assert!(request.len() < 4096);
            request.push(io.read_u8().await.unwrap());
        }
        assert!(request.starts_with(b"CONNECT auth.kimi.com:443 "));
        assert!(
            !String::from_utf8(request)
                .unwrap()
                .contains("original-refresh")
        );
        io.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    assert_eq!(claim().renew(&config, &http).await.err(), Some(NotSent));
    tunnel.await.unwrap();
    for (status, reply, expected) in [
        (400, json!({"error":"invalid_grant"}), Rejected),
        (401, json!({}), Rejected),
        (403, json!({}), Rejected),
        (429, json!({}), Unconfirmed),
        (503, json!({"error":"temporary"}), Unconfirmed),
        (
            200,
            json!({"refresh_token":"rotated-but-incomplete"}),
            Unconfirmed,
        ),
    ] {
        let (http, peer) = auth_fixture::peer(vec![(
            "auth.kimi.com",
            "POST /api/oauth/token",
            status,
            reply,
        )])
        .await;
        assert_eq!(claim().renew(&config, &http).await.err(), Some(expected));
        assert_eq!(peer.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn discovery_failure_precedes_rotation_but_identity_failure_does_not() {
    let grok = app(Provider::GrokBuild, Access::Desktop);
    let mut grant =
        StoredGrant::issue(&grok, "source", None, tokens(grok.provider, "access"), None).unwrap();
    grant.begin_renewal(&grok).unwrap();
    let (http, peer) = auth_fixture::peer(vec![(
        "auth.x.ai",
        "GET /.well-known/openid-configuration",
        503,
        json!({}),
    )])
    .await;
    assert_eq!(
        grant.renew(&grok, &http).await.err(),
        Some(RenewalError::NotSent)
    );
    let discovery = &peer.await.unwrap()[0];
    assert!(discovery.body.is_empty() && !discovery.headers.contains("original-refresh"));

    let claude = app(Provider::Claude, Access::Desktop);
    let mut grant = StoredGrant::issue(
        &claude,
        "source",
        Some(&["user", "org"]),
        tokens(claude.provider, "access"),
        None,
    )
    .unwrap();
    grant.begin_renewal(&claude).unwrap();
    let (http, peer) = auth_fixture::peer(vec![
        (
            "platform.claude.com",
            "POST /v1/oauth/token",
            200,
            json!({
                "access_token":"next","refresh_token":"rotated","expires_in":3600
            }),
        ),
        (
            "api.anthropic.com",
            "GET /api/oauth/profile",
            503,
            json!({}),
        ),
    ])
    .await;
    assert_eq!(
        grant.renew(&claude, &http).await.err(),
        Some(RenewalError::Unconfirmed)
    );
    let requests = peer.await.unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].headers.contains("Bearer next"));
}

#[tokio::test]
async fn secondary_exchanges_never_send_a_parent_credential_to_generation() {
    for good in [true, false] {
        let p = Provider::Copilot;
        let root = if good {
            p.route().unwrap().base_url
        } else {
            "https://foreign.test"
        };
        let (http, peer) = auth_fixture::peer(vec![
            ("api.github.com","GET /user",200,json!({"id":42})),
            ("api.github.com","GET /copilot_internal/v2/token",200,json!({
                "token":"copilot-child","expires_at":crate::unix_time_ms()/1000+900,"endpoints":{"api":root}
            })),
        ]).await;
        let config = app(p, Access::Desktop);
        let result = exchange::complete(&config, &http, "gh", tokens(p, "gho_parent"), None).await;
        assert_eq!(result.is_ok(), good);
        if good {
            let grant = result.unwrap().unwrap();
            assert!(
                grant
                    .token("gh", &config)
                    .unwrap()
                    .ends_with(":copilot-child")
            );
            assert!(grant.can_renew());
            assert!(!json!(grant.info()).to_string().contains("gho_parent"));
        }
        assert!(peer.await.unwrap()[1].headers.contains("Bearer gho_parent"));
        let p = Provider::MuseCode;
        let (http, peer) = auth_fixture::peer(vec![(
            "api.meta.ai",
            "POST /muse-code/key",
            200,
            json!({
                "base_url":"https://api.meta.ai/v1","is_subs_active":true,
                "api_key":"muse-child","require_payment":!good
            }),
        )])
        .await;
        let config = app(p, Access::Desktop);
        let result =
            exchange::complete(&config, &http, "meta", tokens(p, "dca:parent"), None).await;
        assert_eq!(result.is_ok(), good);
        if good {
            let grant = result.unwrap().unwrap();
            assert!(
                grant
                    .token("meta", &config)
                    .unwrap()
                    .ends_with(":muse-child")
            );
            let receipt = serde_json::to_value(grant.info()).unwrap();
            assert_eq!(receipt["subscriptionActive"], true);
            assert_eq!(receipt["canReauthorize"], false);
            assert_eq!(receipt["renewable"], true);
            assert!(!receipt.to_string().contains("dca:parent"));
            assert!(!receipt.to_string().contains("muse-child"));
        }
        assert!(peer.await.unwrap()[0].headers.contains("Bearer dca:parent"));
    }
}
