//! Real PKCE callbacks with synthetic, nonce-bound issuer replies.
use super::*;
use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use device_intake::{intake, use_saved_grant};
use oauth_peer::WireStep;
use serde_json::Value;

pub(super) async fn callback(
    worker: &axum::Router,
    op: Uuid,
    marker: &[u8],
) -> (String, HashMap<String, String>) {
    let begin = intake(worker, op, marker, "", StatusCode::OK).await;
    let auth = &begin["authorization"];
    assert_eq!(auth["flow"], "browser");
    let url = url::Url::parse(auth["authorizationUrl"].as_str().unwrap()).unwrap();
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params["redirect_uri"], RETURN_URI);
    assert_eq!(params["code_challenge_method"], "S256");
    assert!(!params.contains_key("code_verifier"));
    let attempt = auth["attemptId"].as_str().unwrap();
    let reply = format!(
        "{attempt}\n{RETURN_URI}?code=fixture-private-code&state={}",
        params["state"]
    );
    (reply, params)
}

fn step(host: &str, action: &str, reply: Value) -> WireStep {
    (
        host.into(),
        action.into(),
        200,
        "application/json",
        reply.to_string().into_bytes(),
    )
}

fn issuer_script(provider: Provider, params: &HashMap<String, String>, ttl: u64) -> Vec<WireStep> {
    if provider == Provider::Devin {
        assert!(!params.contains_key("client_id"));
        return vec![
            step(
                "api.devin.ai",
                "POST /auth/cli/token",
                json!({"token":"eyJfixture-private"}),
            ),
            step(
                "api.devin.ai",
                "GET /v3/self",
                json!({
                    "user_id":"fixture-private-user","org_id":"fixture-private-org"
                }),
            ),
        ];
    }
    assert_eq!(params["access_type"], "offline");
    assert_eq!(params["client_id"], "fixture");
    let now = unix_time_ms() / 1000;
    let id_token = oidc::sign(&json!({
        "iat":now, "exp":now+300, "iss":"https://accounts.google.com",
        "aud":"fixture","sub":"fixture-private-user","nonce":params["nonce"],
        "email":"fixture-private@example.test","email_verified":true
    }));
    let mut steps = vec![
        step(
            "oauth2.googleapis.com",
            "POST /token",
            json!({
                "access_token":"fixture-private-original","refresh_token":"fixture-private-refresh",
                "expires_in":ttl,"scope":params["scope"],"id_token":id_token
            }),
        ),
        step("www.googleapis.com", "GET /oauth2/v3/certs", oidc::keys()),
    ];
    if provider == Provider::Antigravity {
        steps.push(project());
    }
    steps
}

fn project() -> WireStep {
    step(
        "cloudcode-pa.googleapis.com",
        "POST /v1internal:loadCodeAssist",
        json!({"cloudaicompanionProject":"projects/fixture-project","paidTier":{"id":"fixture"}}),
    )
}

pub(super) async fn google_source(db: &PgPool, vault: Vault, provider: Provider) -> (Vault, Uuid) {
    let marker = match provider {
        Provider::Antigravity => b"Zenith Relay Partner google.antigravity_pkce v1\n".as_slice(),
        Provider::GoogleUltra => b"Zenith Relay Partner google.ultra_pkce v1\n",
        _ => unreachable!(),
    };
    let endpoint = provider.hosted_endpoint().unwrap();
    let (op, _) = authorize(db, &endpoint, marker, None).await;
    let mut hosts: Vec<_> = provider
        .auth_hosts()
        .iter()
        .map(|h| h.to_string())
        .collect();
    if provider == Provider::Antigravity {
        hosts.push("cloudcode-pa.googleapis.com".into());
    }
    let (supply, steps) = tokio::sync::oneshot::channel();
    let (http, login) =
        oauth_peer::serve_script(hosts, async { steps.await.unwrap() }, "", |_| async {}).await;
    let vault = partner_issuer(vault, provider, http);
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let (reply, params) = callback(&worker, op, marker).await;
    let script = issuer_script(provider, &params, 3600);
    let count = script.len();
    supply.send(script).unwrap();
    let saved = intake(&worker, op, marker, &reply, StatusCode::OK).await;
    assert_eq!(login.await.unwrap().len(), count);
    (
        vault,
        serde_json::from_value(saved["source_id"].clone()).unwrap(),
    )
}

pub(super) fn run_in_google_fixture() -> bool {
    // Do not mutate the test runner's environment or use an operator's settings.
    const CHILD: &str = "RELAY_TEST_ULTRA_ISOLATED";
    if std::env::var_os(CHILD).is_none() {
        let test = std::thread::current().name().unwrap().to_owned();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", &test])
            .env(CHILD, "yes")
            .env_remove("RELAY_ANTIGRAVITY_CLIENT_SECRET")
            .env("RELAY_GOOGLE_ULTRA_CLIENT_SECRET", "fixture-only")
            .env("RELAY_GOOGLE_ULTRA_CLIENT_VERSION", "fixture-version")
            .output()
            .unwrap();
        let result = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && result.contains("1 passed;"),
            "{result}"
        );
        return true;
    }
    false
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn google_and_devin_bind_pkce_identity_through_restart_catalog_and_generation() {
    if run_in_google_fixture() {
        return;
    }
    let (cluster, db, disabled) = fixture().await;
    for (provider, marker) in [
        (
            Provider::Antigravity,
            b"Zenith Relay Partner google.antigravity_pkce v1\n".as_slice(),
        ),
        (
            Provider::GoogleUltra,
            b"Zenith Relay Partner google.ultra_pkce v1\n",
        ),
        (Provider::Devin, DEVIN),
    ] {
        let endpoint = provider.hosted_endpoint().unwrap();
        let (op, upload) = authorize(&db, &endpoint, marker, None).await;
        let mut hosts: Vec<_> = provider
            .auth_hosts()
            .iter()
            .map(|h| h.to_string())
            .collect();
        if provider == Provider::Antigravity {
            hosts.push("cloudcode-pa.googleapis.com".into());
        }
        let (supply, steps) = tokio::sync::oneshot::channel();
        let (http, peer) =
            oauth_peer::serve_script(hosts, async { steps.await.unwrap() }, "", |_| async {}).await;
        let vault = partner_issuer(disabled.clone(), provider, http);
        let id = vault
            .grant_target(ORIGIN, op, &upload)
            .await
            .unwrap()
            .source;
        let worker = crate::transfers::router(ORIGIN, vault).await.unwrap();
        let (reply, params) = callback(&worker, op, marker).await;
        assert!(supply.send(issuer_script(provider, &params, 80)).is_ok());
        let saved = intake(&worker, op, marker, &reply, StatusCode::OK).await;
        assert_eq!(saved["state"], "saved");
        assert_eq!(saved["source_id"], json!(id));
        assert_eq!(saved["grant_info"]["canReauthorize"], true);
        assert_eq!(
            saved["grant_info"]["renewable"],
            provider != Provider::Devin
        );
        intake(&worker, op, marker, &reply, StatusCode::UNAUTHORIZED).await;
        drop(worker);
        let calls = peer.await.unwrap();
        let token_request = &calls[0];
        let verifier = if provider == Provider::Devin {
            let request: Value = serde_json::from_slice(&token_request.body).unwrap();
            request["code_verifier"].as_str().unwrap().to_owned()
        } else {
            token_request.form()["code_verifier"].clone()
        };
        let hash = digest::digest(&digest::SHA256, verifier.as_bytes());
        assert_eq!(params["code_challenge"], URL_SAFE_NO_PAD.encode(hash));
        let dpop = provider == Provider::GoogleUltra;
        assert_eq!(token_request.headers.contains("dpop: "), dpop);
        if dpop {
            assert_eq!(token_request.form()["client_secret"], "fixture-only");
        }

        let mut renewal = vec![];
        let expected = if provider == Provider::Devin {
            "devin-session-token$eyJfixture-private"
        } else {
            renewal.push(step("oauth2.googleapis.com", "POST /token", json!({
                "access_token":"fixture-private-rotated","expires_in":3600,"scope":params["scope"]
            })));
            renewal.push(step(
                "www.googleapis.com",
                "GET /oauth2/v3/userinfo",
                json!({"sub":"fixture-private-user"}),
            ));
            if provider == Provider::Antigravity {
                renewal.push(project());
            }
            "fixture-private-rotated"
        };
        let (http, refresh) = oauth_peer::serve_bytes(renewal, "").await;
        let reopened = Vault::open(
            &disabled.pool,
            ORIGIN,
            &cluster.temp.path().join("vault"),
            &cluster.temp.path().join("key"),
        )
        .await
        .unwrap();
        let reader = partner_issuer(reopened, provider, http);
        use_saved_grant(&reader, id, &endpoint, expected, None).await;
        let calls = refresh.await.unwrap();
        if provider == Provider::Devin {
            assert!(calls.is_empty());
        } else {
            assert_eq!(calls[0].form()["refresh_token"], "fixture-private-refresh");
            assert_eq!(calls[0].headers.contains("dpop: "), dpop);
            if dpop {
                assert_eq!(calls[0].form()["client_secret"], "fixture-only");
            }
            assert!(calls[1].headers.contains("Bearer fixture-private-rotated"));
        }
        reader.revoke(id, Purpose::Provider, 1).await.unwrap();
        assert!(reader.read_source(id, &endpoint, 1, None).await.is_err());
    }
}
