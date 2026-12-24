use crate::test_cluster as cluster;

use super::{oidc::NamedProvider, *};
use axum::Json;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use openssl::rsa::Rsa;
use serde_json::Value;
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::Notify};
use url::Url;
use zeroize::Zeroizing;

#[cfg(feature = "caddy-tests")]
mod edge_roles;
#[cfg(feature = "local-account-workspace")]
mod email_links;
mod history;
mod owner_profile;
mod referral_payouts;
mod totp_proofs;

const SECRET: &str = "synthetic-login-client-secret";
const GOOGLE: &str = "customer-test.apps.googleusercontent.com";
const TELEGRAM: &str = "70123456";
const EMAIL: &str = "relay-email-fixture";
const EMAIL_ISSUER: &str = "https://identity.example.test";
const PASSWORD_RESET: &str = "https://identity.example.test/reset";
const API: &str = "/api/hosted/v1";

struct Issuer {
    site: String,
    email_method: String,
    key: EncodingKey,
    keys: Value,
    exchanges: AtomicUsize,
    pause: Mutex<Option<Arc<ExchangePause>>>,
}

#[derive(Default)]
struct ExchangePause {
    entered: Notify,
    release: Notify,
}

fn gzip_json(value: &Value) -> Response {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    serde_json::to_writer(&mut encoder, value).unwrap();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_ENCODING, "gzip"),
        ],
        encoder.finish().unwrap(),
    )
        .into_response()
}

async fn exchange(
    State(issuer): State<Arc<Issuer>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    issuer.exchanges.fetch_add(1, Ordering::Relaxed);
    let client = match name.as_str() {
        "google" => GOOGLE,
        "telegram" => TELEGRAM,
        name if name == issuer.email_method => EMAIL,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let Ok(form) = serde_urlencoded::from_str::<HashMap<String, String>>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(((subject, challenge), nonce)) = form.get("code").and_then(|code| {
        let mut parts = code.split('.');
        Some(((parts.next()?, parts.next()?), parts.next()?))
    }) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let verifier = form.get("code_verifier").unwrap();
    let pkce = URL_SAFE_NO_PAD.encode(ring::digest::digest(
        &ring::digest::SHA256,
        verifier.as_bytes(),
    ));
    let redirect = format!("{}{API}/auth/customer/{name}/callback", issuer.site);
    let basic = format!("Basic {}", STANDARD.encode(format!("{client}:{SECRET}")));
    if form.get("client_id").map(String::as_str) != Some(client)
        || form.get("grant_type").map(String::as_str) != Some("authorization_code")
        || form.get("redirect_uri") != Some(&redirect)
        || pkce != challenge
        || match client {
            GOOGLE => {
                form.get("client_secret").map(String::as_str) != Some(SECRET)
                    || headers.contains_key(header::AUTHORIZATION)
            }
            TELEGRAM => {
                form.contains_key("client_secret")
                    || browser::one(&headers, "authorization") != Some(&basic)
            }
            _ => form.contains_key("client_secret") || headers.contains_key(header::AUTHORIZATION),
        }
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let pause = issuer.pause.lock().unwrap().take();
    if let Some(pause) = pause {
        pause.entered.notify_one();
        pause.release.notified().await;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let iss = match NamedProvider::parse(&name) {
        Some(NamedProvider::Google) if subject == "first" => "accounts.google.com".into(),
        Some(method) => method.registration(client).issuer,
        None => EMAIL_ISSUER.into(),
    };
    let mut claims = json!({
        "iss":iss,"aud":client,"sub":subject,
        "iat":now,"exp":now+120,"email":"unused@example.test",
    });
    if client != TELEGRAM {
        claims["nonce"] = json!(nonce);
    }
    if matches!(client, GOOGLE | TELEGRAM) {
        match subject {
            "first" | "linked-to-email" => {
                claims["name"] = json!("　Алекс 李 ");
                claims["email_verified"] = json!(true);
            }
            "verified-email-only" => claims["email_verified"] = json!(true),
            "invalid-name" => claims["name"] = json!("Алекс\u{202e}李"),
            "non-text-name" => claims["name"] = json!({"full":"Алекс 李"}),
            _ => (),
        }
    }
    if client == EMAIL {
        if subject != "missing-email-claims" {
            claims["email_verified"] = json!(subject != "unverified-email");
        }
        claims["auth_time"] = json!(if subject == "stale-email" {
            now - 120
        } else {
            now
        });
    }
    let mut head = Header::new(Algorithm::RS256);
    head.kid = Some("fixture".into());
    let response = json!({"id_token":encode(&head, &claims, &issuer.key).unwrap()});
    if client == TELEGRAM {
        gzip_json(&response)
    } else {
        Json(response).into_response()
    }
}

struct Attempt {
    state: String,
    challenge: String,
    nonce: Option<String>,
    cookie: String,
}

struct Site {
    url: String,
    client: reqwest::Client,
}

fn cookie(response: &reqwest::Response, name: &str) -> String {
    let prefix = format!("{name}=");
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| v.starts_with(&prefix).then(|| v.split(';').next().unwrap()))
        .expect("fixture cookie")
        .into()
}

fn location(response: &reqwest::Response) -> &str {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn link_receipt(response: &reqwest::Response) -> (String, Uuid) {
    let confirmation = location(response)
        .strip_prefix("/app/profile?login_link=finish&link_confirmation=")
        .and_then(|value| value.strip_suffix("#security"))
        .and_then(|id| Uuid::try_parse(id).ok())
        .expect("link confirmation redirect");
    (cookie(response, "__Host-relay_customer_link"), confirmation)
}

impl Site {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.get(format!("{}{API}/{path}", self.url))
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{API}/{path}", self.url))
            .header(header::ORIGIN, &self.url)
    }

    async fn start(&self, method: &str, principal: Option<(&str, &str)>) -> Attempt {
        let query = if principal.is_some() {
            "?purpose=link"
        } else {
            ""
        };
        self.start_with_query(method, principal, query).await
    }

    async fn start_with_query(
        &self,
        method: &str,
        principal: Option<(&str, &str)>,
        query: &str,
    ) -> Attempt {
        let mut request = self.post(&format!("auth/customer/{method}/begin{query}"));
        if let Some((session, csrf)) = principal {
            request = request
                .header(header::COOKIE, session)
                .header("x-relay-csrf", csrf);
        }
        let response = request.send().await.unwrap().error_for_status().unwrap();
        let cookie = cookie(&response, ATTEMPT);
        let value = response.json::<Value>().await.unwrap();
        let url = Url::parse(value["data"]["authorization_url"].as_str().unwrap()).unwrap();
        let mut params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        let email_login = NamedProvider::parse(method).is_none();
        let email_link = principal.is_some() && email_login;
        let email_profile = email_login && query != "?purpose=review";
        let sign_in_profile =
            query == "?purpose=owner-link" || principal.is_none() && query != "?purpose=review";
        assert_eq!(
            params["scope"],
            match method {
                "google" if sign_in_profile => "openid profile email",
                "telegram" if sign_in_profile => "openid profile",
                "google" => "openid email",
                _ if email_profile => "openid email",
                _ => "openid",
            }
        );
        if method == "telegram" {
            assert_eq!(
                url.origin().ascii_serialization(),
                "https://oauth.telegram.org"
            );
            assert_eq!(url.path(), "/auth");
            assert_eq!(params["response_type"], "code");
            assert_eq!(params["client_id"], TELEGRAM);
        }
        assert_eq!(
            params
                .get("claims")
                .map(|claims| serde_json::from_str::<Value>(claims).unwrap()),
            if email_link {
                Some(
                    json!({"id_token":{"email":{"essential":true},"email_verified":{"essential":true}}}),
                )
            } else if email_profile {
                Some(json!({"id_token":{"email":null,"email_verified":null}}))
            } else {
                None
            }
        );
        assert_eq!(
            params.get("max_age").map(String::as_str),
            email_link.then_some("0")
        );
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(
            params["redirect_uri"],
            format!("{}{API}/auth/customer/{method}/callback", self.url)
        );
        let nonce = params.remove("nonce");
        assert_eq!(nonce.is_some(), method != "telegram");
        Attempt {
            state: params.remove("state").unwrap(),
            challenge: params.remove("code_challenge").unwrap(),
            nonce,
            cookie,
        }
    }

    async fn callback(&self, method: &str, attempt: &Attempt, subject: &str) -> reqwest::Response {
        let code = format!(
            "{subject}.{}.{}",
            attempt.challenge,
            attempt.nonce.as_deref().unwrap_or("-")
        );
        self.get(&format!("auth/customer/{method}/callback"))
            .header(header::COOKIE, &attempt.cookie)
            .query(&[("state", &attempt.state), ("code", &code)])
            .send()
            .await
            .unwrap()
    }

    async fn sign_in(&self, method: &str, subject: &str) -> reqwest::Response {
        self.callback(method, &self.start(method, None).await, subject)
            .await
    }

    async fn account(&self, session: &str) -> Value {
        self.get("account")
            .header(header::COOKIE, session)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["data"]
            .clone()
    }

    async fn finish_link(
        &self,
        session: &str,
        csrf: &str,
        ticket: &str,
        confirmation: Uuid,
    ) -> reqwest::Response {
        self.post(&format!(
            "account/login-methods/finish?confirmation={confirmation}"
        ))
        .header(header::COOKIE, format!("{session}; {ticket}"))
        .header("x-relay-csrf", csrf)
        .send()
        .await
        .unwrap()
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn customer_methods_link_only_with_both_proofs_and_reuse_one_workspace() {
    with_control_site(check_methods).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sign_in_reports_only_matched_provider_errors_and_preserves_the_destination() {
    with_control_site(async |site, _, issuer, _, _| {
        for (method, fields, expected) in [
            ("google", "error=access_denied", "cancelled"),
            (
                "telegram",
                "error=temporarily_unavailable",
                "provider-unavailable",
            ),
            ("google", "error=access_denied&code=conflict", "denied"),
            ("google", "error=access_denied&iss=other", "denied"),
            (
                "telegram",
                "error=unknown&error_description=private",
                "denied",
            ),
        ] {
            let attempt = site.start_with_query(method, None, "?next=keys").await;
            let path = format!(
                "auth/customer/{method}/callback?state={}&{fields}",
                attempt.state
            );
            let response = site.get(&path).send().await.unwrap();
            assert_eq!(location(&response), "/login#browser");
            let callback = || site.get(&path).header(header::COOKIE, &attempt.cookie);
            let response = callback().send().await.unwrap();
            assert_eq!(location(&response), format!("/login?next=keys#{expected}"));
            assert!(!response.headers().contains_key(header::SET_COOKIE));
            assert_eq!(
                location(&callback().send().await.unwrap()),
                "/login#expired"
            );
        }
        assert_eq!(issuer.exchanges.load(Ordering::Relaxed), 0);
        let attempt = site.start("google", None).await;
        let rejected = site
            .get("auth/customer/google/callback")
            .header(header::COOKIE, &attempt.cookie)
            .query(&[("state", attempt.state.as_str()), ("code", "invalid")])
            .send()
            .await
            .unwrap();
        assert_eq!(location(&rejected), "/login#verification-failed");
        assert!(!rejected.headers().contains_key(header::SET_COOKIE));
        assert_eq!(issuer.exchanges.load(Ordering::Relaxed), 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sign_in_creates_one_workspace_per_verified_identity_when_open() {
    with_control_site(async |site, boot, _, _, realm| {
        let row_counts = || {
            sqlx::query_as::<_, (i64, i64, i64)>(
                "SELECT (SELECT count(*) FROM relay_hosted.workspaces),
                        (SELECT count(*) FROM relay_hosted.qualification_subjects),
                        (SELECT count(*) FROM relay_hosted.customer_sessions)",
            )
            .fetch_one(boot)
        };
        let review = site.start_with_query("telegram", None, "?purpose=review").await;
        let review = site.callback("telegram", &review, "review-only").await;
        assert!(location(&review).starts_with("/login?review=1#review="));
        assert!(!review.headers().contains_key(header::SET_COOKIE));
        assert_eq!(row_counts().await.unwrap(), (0, 0, 0));
        db::enable_runtime_workspace(boot, &site.url).await.unwrap();

        let inviter = site.sign_in("google", "first").await;
        assert_eq!(location(&inviter), "/app/overview");
        let inviter = cookie(&inviter, SESSION);
        let inviter_workspace = site.account(&inviter).await["workspace_id"].clone();
        let referrals = |session: &str| {
            site.get("account/referrals")
                .header(header::COOKIE, session)
                .send()
        };
        let invite = referrals(&inviter).await.unwrap().json::<Value>().await.unwrap();
        let code = invite["data"]["code"].as_str().unwrap();
        let query = format!("?ref={code}&next=keys");

        let first = site.start_with_query("telegram", None, &query).await;
        let second = site.start_with_query("telegram", None, &query).await;
        let (invited, repeat) = tokio::join!(
            site.callback("telegram", &first, "first"),
            site.callback("telegram", &second, "first"),
        );
        assert_eq!(location(&invited), "/app/keys");
        assert_eq!(location(&repeat), "/app/keys");
        let invited = cookie(&invited, SESSION);
        let invited_account = site.account(&invited).await;
        assert_eq!(invited_account["display_name"], "Алекс 李");
        assert!(invited_account["email_name"].is_null());
        assert_eq!(invited_account["wallet"]["available_micro_usd"], "0");
        assert_eq!(invited_account["wallet"]["reserved_micro_usd"], "0");
        let invited_workspace = invited_account["workspace_id"].clone();
        assert_eq!(site.account(&cookie(&repeat, SESSION)).await["workspace_id"], invited_workspace);
        assert_ne!(invited_workspace, inviter_workspace, "matching profile names and subjects across providers do not merge accounts");
        assert_eq!(row_counts().await.unwrap(), (2, 2, 3));

        let invite = referrals(&inviter).await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(invite["data"]["invited"], 1);
        let invite = referrals(&invited).await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(invite["data"]["welcome"]["bonus_bps"], 500);
        let other_code = invite["data"]["code"].as_str().unwrap();
        assert_ne!(other_code, code);
        let legacy = format!("?purpose=register&ref={other_code}&next=keys");
        let repeat = site.start_with_query("google", None, &legacy).await;
        let repeat = site.callback("google", &repeat, "first").await;
        assert_eq!(location(&repeat), "/app/keys");
        let repeat = cookie(&repeat, SESSION);
        assert_eq!(site.account(&repeat).await["workspace_id"], inviter_workspace);
        let invite = referrals(&repeat).await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(invite["data"]["code"], code);
        assert!(invite["data"]["welcome"].is_null());

        let email_method = realm.to_string();
        let first_email = site.sign_in(&email_method, "first").await;
        assert_eq!(location(&first_email), "/app/overview");
        let email_workspace = site.account(&cookie(&first_email, SESSION)).await["workspace_id"].clone();
        assert_ne!(email_workspace, inviter_workspace);
        assert_ne!(email_workspace, invited_workspace);
        let repeat_email = site.sign_in(&email_method, "first").await;
        assert_eq!(location(&repeat_email), "/app/overview");
        assert_eq!(site.account(&cookie(&repeat_email, SESSION)).await["workspace_id"], email_workspace);
        assert_eq!(row_counts().await.unwrap(), (3, 3, 6));

        let in_flight = site.start_with_query("telegram", None, &query).await;
        sqlx::query("UPDATE relay_hosted.service_control SET mode='maintenance',qualification_scope_ref=NULL,revision=revision+1")
            .execute(boot).await.unwrap();
        let stale = site.callback("telegram", &in_flight, "new").await;
        assert_eq!(location(&stale), format!("/login{query}#expired"));
        let closed = site.start_with_query("telegram", None, &query).await;
        let closed = site.callback("telegram", &closed, "new").await;
        assert_eq!(location(&closed), format!("/login{query}#registration-closed"));
        assert!(!closed.headers().contains_key(header::SET_COOKIE));
        assert_eq!(row_counts().await.unwrap(), (3, 3, 6));
        let returning = site.sign_in("telegram", "first").await;
        assert_eq!(location(&returning), "/app/overview");
        let returning = cookie(&returning, SESSION);
        assert_eq!(site.account(&returning).await["workspace_id"], invited_workspace);
        let invite = referrals(&returning).await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(invite["data"]["code"], other_code);
        assert_eq!(row_counts().await.unwrap(), (3, 3, 7));
    }).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn social_sign_in_accepts_missing_and_invalid_names() {
    with_control_site(async |site, boot, _, _, _| {
        db::enable_runtime_workspace(boot, &site.url).await.unwrap();
        for method in ["google", "telegram"] {
            for (subject, expected) in [
                (
                    "verified-email-only",
                    (method == "google").then_some("unused"),
                ),
                ("missing-name", None),
                ("invalid-name", None),
                ("non-text-name", None),
            ] {
                let signed_in = site.sign_in(method, subject).await;
                assert_eq!(location(&signed_in), "/app/overview", "{method}/{subject}");
                let account = site.account(&cookie(&signed_in, SESSION)).await;
                assert_eq!(
                    account["display_name"].as_str(),
                    expected,
                    "{method}/{subject}"
                );
                assert!(account["email_name"].is_null());
            }
        }
    })
    .await;
}

async fn with_control_site(check: impl AsyncFnOnce(&Site, &PgPool, &Issuer, Uuid, Uuid)) {
    with_configured_site(|_| {}, check).await;
}

async fn with_configured_site(
    customize: impl FnOnce(&mut Customer),
    check: impl AsyncFnOnce(&Site, &PgPool, &Issuer, Uuid, Uuid),
) {
    serve_fixture(
        async |state, _, _| customize(state.customer.as_mut().unwrap()),
        async |site, boot, issuer, owner, realm, ()| check(site, boot, issuer, owner, realm).await,
    )
    .await;
}

async fn serve_fixture<T>(
    customize: impl AsyncFnOnce(&mut http::StateData, &PgPool, Uuid) -> T,
    check: impl AsyncFnOnce(&Site, &PgPool, &Issuer, Uuid, Uuid, T),
) {
    let cluster = cluster::Cluster::new();
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (mut state, issuer_listener, mock, issuer, owner) =
        control_fixture(&cluster, &boot, &origin).await;
    let fixture = customize(&mut state, &boot, owner).await;
    let realm = state.customer.as_ref().unwrap().provider_id();
    let router = http::router(state, None).unwrap();
    let site = Site {
        url: origin,
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
    };
    tokio::select! {
        result = axum::serve(issuer_listener, mock) => panic!("fixture token server stopped: {result:?}"),
        result = axum::serve(listener, router) => panic!("fixture Relay stopped: {result:?}"),
        _ = check(&site, &boot, &issuer, owner, realm, fixture) => (),
    }
}

async fn control_fixture(
    cluster: &cluster::Cluster,
    boot: &PgPool,
    origin: &str,
) -> (http::StateData, TcpListener, Router, Arc<Issuer>, Uuid) {
    db::migrate(boot, origin).await.unwrap();
    cluster.create_logins(boot, &["fixture_runtime"]).await;
    sqlx::raw_sql("GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
        GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime")
        .execute(boot).await.unwrap();
    let grants =
        include_str!("../../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime");
    sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
        .execute(boot)
        .await
        .unwrap();
    let runtime = PgPool::connect(&cluster.dsn("fixture_runtime"))
        .await
        .unwrap();
    let owner = Uuid::new_v4();
    sqlx::query(
        "SELECT relay_hosted.bind_first_owner(id,1,public_origin,$1,'\\x42','{}',
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+60000) FROM relay_hosted.installations",
    ).bind(owner).execute(boot).await.unwrap();
    db::check_runtime(&runtime, origin).await.unwrap();

    let realm = Uuid::new_v4();
    let rsa = Rsa::generate(2048).unwrap();
    let issuer = Arc::new(Issuer {
        site: origin.into(),
        email_method: realm.to_string(),
        key: EncodingKey::from_rsa_der(&rsa.private_key_to_der().unwrap()),
        keys: json!({"keys":[{"kty":"RSA","kid":"fixture","alg":"RS256",
            "n":URL_SAFE_NO_PAD.encode(rsa.n().to_vec()),"e":URL_SAFE_NO_PAD.encode(rsa.e().to_vec())}]}),
        exchanges: AtomicUsize::new(0),
        pause: Mutex::default(),
    });
    let issuer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", issuer_listener.local_addr().unwrap());
    let mock = Router::new()
        .route("/{name}/token", post(exchange))
        .route(
            "/jwks",
            get(|State(issuer): State<Arc<Issuer>>| async move { Json(issuer.keys.clone()) }),
        )
        .route(
            "/telegram/jwks",
            get(|State(issuer): State<Arc<Issuer>>| async move {
                let mut keys = issuer.keys.clone();
                keys["keys"].as_array_mut().unwrap().push(json!({
                    "kty":"EC", "alg":"ES256K", "crv":"secp256k1", "kid":"unused",
                    "use":"sig", "x":"AQ", "y":"Ag",
                }));
                gzip_json(&keys)
            }),
        )
        .with_state(issuer.clone());
    let mut providers: Vec<_> = [
        (NamedProvider::Google, GOOGLE, 81),
        (NamedProvider::Telegram, TELEGRAM, 82),
    ]
    .into_iter()
    .map(|(method, client, tag)| {
        let mut registration = method.registration(client);
        registration.token_endpoint = format!("{endpoint}/{}/token", method.name());
        registration.jwks_uri = if method == NamedProvider::Telegram {
            format!("{endpoint}/telegram/jwks")
        } else {
            format!("{endpoint}/jwks")
        };
        let redirect = format!("{origin}{API}/auth/customer/{}/callback", method.name());
        let wire = oidc::Wire::new(
            registration,
            redirect,
            method.token_auth(Zeroizing::new(SECRET.into())),
        )
        .unwrap();
        Provider::Named {
            method,
            wire: Box::new(wire),
            subject_key: hmac::Key::new(hmac::HMAC_SHA256, &[tag; 32]),
        }
    })
    .collect();
    let email = oidc::Provider::new(
        OidcSettings {
            id: realm,
            issuer: EMAIL_ISSUER.into(),
            client_id: EMAIL.into(),
            authorization_endpoint: format!("{EMAIL_ISSUER}/authorize"),
            token_endpoint: format!("{endpoint}/{realm}/token"),
            jwks_uri: format!("{endpoint}/jwks"),
            show_as_email: true,
            password_reset_url: Some(PASSWORD_RESET.into()),
        },
        origin,
        &[83; 32],
    )
    .unwrap();
    providers.push(Provider::Custom(Box::new(email)));
    let customer = Customer {
        #[cfg(feature = "local-account-workspace")]
        local_subject: None,
        realm: Realm {
            id: realm,
            issuer: format!("{origin}/identity/customer"),
            client_id: "relay-hosted".into(),
            binding: [53; 32],
        },
        providers,
        key: hmac::Key::new(hmac::HMAC_SHA256, &[79; 32]),
        challenge_key: hmac::Key::new(hmac::HMAC_SHA256, &[81; 32]),
        browser_instance: Uuid::new_v4(),
        attempts: Attempts::default(),
        email: None,
        confirmations: Confirmations::default(),
        referral_bps: 500,
        referral_payouts: Default::default(),
        totp_key: totp::Key::derive(&[71; 32]),
    };
    (
        http::StateData {
            pool: runtime,
            origin: origin.into(),
            display_name: "Relay".into(),
            logo: None,
            landing_activity: false,
            policies: Default::default(),
            public_pricing: Default::default(),
            capture: None,
            auth: None,
            customer: Some(customer),
        },
        issuer_listener,
        mock,
        issuer,
        owner,
    )
}

async fn approve_testers(boot: &PgPool, owner: Uuid, realm: Uuid, candidates: &[Uuid]) -> Uuid {
    let scope = Uuid::new_v4();
    sqlx::query("INSERT INTO relay_hosted.configuration_revisions
        (id,revision,expected_revision,mode,reason_code,actor_id,provider_id,candidate_ids,created_at,expires_at)
        VALUES($1,2,1,'qualification','verify_customer_access',$2,$3,$4,now(),now()+interval '30 minutes')")
        .bind(scope).bind(owner).bind(realm).bind(candidates).execute(boot).await.unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest)
        SELECT $1,subject_digest FROM relay_hosted.identity_candidates WHERE id=ANY($2)",
    )
    .bind(scope)
    .bind(candidates)
    .execute(boot)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=$1")
        .bind(scope).execute(boot).await.unwrap();
    scope
}

async fn check_methods(site: &Site, boot: &PgPool, issuer: &Issuer, owner: Uuid, realm: Uuid) {
    let config = site
        .get("public/config")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        config["data"]["login_methods"],
        json!(["google", "telegram", realm])
    );
    assert_eq!(config["data"]["registration_open"], false);
    let proof = site.start("google", None).await;
    assert_eq!(
        location(&site.callback("telegram", &proof, "first").await),
        "/login#expired"
    );
    assert_eq!(issuer.exchanges.load(Ordering::Relaxed), 0);
    let review = site.callback("google", &proof, "first").await;
    let review =
        Uuid::parse_str(location(&review).strip_prefix("/login#review=").unwrap()).unwrap();
    let other = site.sign_in("telegram", "separate").await;
    let other = Uuid::parse_str(location(&other).strip_prefix("/login#review=").unwrap()).unwrap();
    let email_method = realm.to_string();
    let email = site.sign_in(&email_method, "email").await;
    let email = Uuid::parse_str(location(&email).strip_prefix("/login#review=").unwrap()).unwrap();
    let candidates = [review, other, email];
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.workspaces")
            .fetch_one(boot)
            .await
            .unwrap(),
        0
    );

    approve_testers(boot, owner, realm, &candidates).await;

    let google = site.sign_in("google", "first").await;
    assert_eq!(location(&google), "/app/overview");
    let session = cookie(&google, SESSION);
    let account = site.account(&session).await;
    let csrf = account["csrf_token"].as_str().unwrap();
    assert!(account["password_reset_url"].is_null());
    assert!(account["email_name"].is_null());
    let rename = |session: &str| {
        site.client
            .patch(format!("{}{API}/account/profile", site.url))
            .header(header::COOKIE, session)
    };
    assert_eq!(
        rename(&session)
            .header(header::ORIGIN, "https://different.example.test")
            .header("x-relay-csrf", csrf)
            .json(&json!({"display_name": "Wrong origin"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        rename(&session)
            .header(header::ORIGIN, &site.url)
            .json(&json!({"display_name": "No CSRF"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for body in [
        json!({"display_name":"Unexpected scope","workspace_id":account["workspace_id"]}),
        json!({"display_name":"Too\u{202e}Long"}),
    ] {
        assert_eq!(
            rename(&session)
                .header(header::ORIGIN, &site.url)
                .header("x-relay-csrf", csrf)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(site.account(&session).await["display_name"], "Алекс 李");
    let renamed = rename(&session)
        .header(header::ORIGIN, &site.url)
        .header("x-relay-csrf", csrf)
        .json(&json!({"display_name":" Мария 李 "}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(renamed["data"]["display_name"], "Мария 李");
    let unlinked = site.sign_in("telegram", "first").await;
    assert_eq!(
        location(&unlinked),
        "/login#denied",
        "same email and subject from another issuer do not link"
    );
    assert_eq!(
        site.post("auth/customer/telegram/begin?purpose=link")
            .header(header::COOKIE, &session)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    let proof = site.start("telegram", Some((&session, csrf))).await;
    let separate = site.callback("telegram", &proof, "separate").await;
    let (ticket, confirmation) = link_receipt(&separate);
    assert_eq!(
        site.finish_link(&session, csrf, &ticket, confirmation)
            .await
            .status(),
        StatusCode::CONFLICT
    );

    let keys = site.start_with_query("google", None, "?next=keys").await;
    let signed_in = site.callback("google", &keys, "first").await;
    assert_eq!(location(&signed_in), "/app/keys");
    let another_session = cookie(&signed_in, SESSION);
    let another_account = site.account(&another_session).await;
    assert_eq!(another_account["display_name"], "Мария 李");
    let another_csrf = another_account["csrf_token"].as_str().unwrap();
    let proof = site.start("telegram", Some((&session, csrf))).await;
    let linked = site.callback("telegram", &proof, "first").await;
    let (ticket, confirmation) = link_receipt(&linked);
    assert_eq!(
        site.finish_link(&another_session, another_csrf, &ticket, confirmation)
            .await
            .status(),
        StatusCode::CONFLICT
    );

    let proof = site.start("telegram", Some((&session, csrf))).await;
    let linked = site.callback("telegram", &proof, "first").await;
    assert!(
        linked
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|v| v.to_str().unwrap().split_once('=').unwrap().0 != SESSION)
    );
    let (ticket, confirmation) = link_receipt(&linked);
    let before = site
        .get("account/login-methods")
        .header(header::COOKIE, &session)
        .send()
        .await
        .unwrap();
    assert_eq!(
        before.json::<Value>().await.unwrap()["data"]["linked"],
        json!(["google"])
    );
    assert_eq!(
        site.finish_link(&session, "invalid", &ticket, confirmation)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let confirmed = site
        .finish_link(&session, csrf, &ticket, confirmation)
        .await
        .error_for_status()
        .unwrap();
    assert_eq!(
        confirmed.json::<Value>().await.unwrap()["data"]["linked"],
        "telegram"
    );
    assert_eq!(
        site.finish_link(&session, csrf, &ticket, confirmation)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let telegram = site.sign_in("telegram", "first").await;
    let linked_account = site.account(&cookie(&telegram, SESSION)).await;
    assert_eq!(linked_account["workspace_id"], account["workspace_id"]);
    assert_eq!(linked_account["display_name"], "Мария 李");
    assert!(linked_account["password_reset_url"].is_null());
    check_email_link(site, &email_method, &session, &account, &another_session).await;
    check_logout_during_sign_in(site, boot, issuer).await;
    rename(&session)
        .header(header::ORIGIN, &site.url)
        .header("x-relay-csrf", csrf)
        .json(&json!({"display_name": ""}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let returning = site.sign_in("google", "first").await;
    assert!(site.account(&cookie(&returning, SESSION)).await["display_name"].is_null());
    let returning = site.sign_in("telegram", "first").await;
    assert!(site.account(&cookie(&returning, SESSION)).await["display_name"].is_null());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.workspaces")
            .fetch_one(boot)
            .await
            .unwrap(),
        1
    );

    sqlx::query("INSERT INTO relay_hosted.customer_totp(user_id,factor_id,seed,last_step)
        SELECT owner_user_id,gen_random_uuid(),decode(repeat('61',32),'hex'),0 FROM relay_hosted.workspaces")
        .execute(boot).await.unwrap();
    let second_factor = site.sign_in("telegram", "first").await;
    assert_eq!(location(&second_factor), "/login#totp");
    let keys = site
        .start_with_query(&email_method, None, "?next=keys")
        .await;
    let second_factor = site.callback(&email_method, &keys, "fresh-email").await;
    assert_eq!(location(&second_factor), "/login?next=keys#totp");

    check_password_recovery(site, &email_method).await;
}

async fn check_logout_during_sign_in(site: &Site, boot: &PgPool, issuer: &Issuer) {
    let sessions = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.customer_sessions")
            .fetch_one(boot)
    };
    for during_exchange in [true, false] {
        let session = cookie(&site.sign_in("google", "first").await, SESSION);
        let account = site.account(&session).await;
        let csrf = account["csrf_token"].as_str().unwrap();
        let attempt = site.start("google", None).await;
        let before = sessions().await.unwrap();
        let mut barrier = None;
        let mut pause = None;
        if during_exchange {
            let exchange = Arc::new(ExchangePause::default());
            *issuer.pause.lock().unwrap() = Some(exchange.clone());
            pause = Some(exchange);
        } else {
            let mut tx = boot.begin().await.unwrap();
            sqlx::query(
                "SELECT relay_hosted.lock_customer_login_proof(provider_id,subject_digest)
                 FROM relay_hosted.customer_sessions WHERE workspace_id=$1 LIMIT 1",
            )
            .bind(Uuid::parse_str(account["workspace_id"].as_str().unwrap()).unwrap())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            barrier = Some(tx);
        }

        let cancel = async {
            tokio::time::timeout(Duration::from_secs(3), async {
                if let Some(exchange) = &pause {
                    exchange.entered.notified().await;
                } else {
                    wait_for_customer_proof_write(boot).await;
                }
            })
            .await
            .expect("callback reached the held stage");
            let ended = site
                .post("auth/customer/logout")
                .header(header::COOKIE, format!("{session}; {}", attempt.cookie))
                .header("x-relay-csrf", csrf)
                .send()
                .await
                .unwrap();
            assert_eq!(ended.status(), StatusCode::OK);
            if let Some(exchange) = pause {
                exchange.release.notify_one();
            }
            if let Some(tx) = barrier {
                tx.commit().await.unwrap();
            }
        };
        let (late, ()) = tokio::join!(site.callback("google", &attempt, "first"), cancel);
        assert_eq!(location(&late), "/login#expired");
        assert!(!late.headers().contains_key(header::SET_COOKIE));
        assert_eq!(
            site.get("account")
                .header(header::COOKIE, &session)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let fresh = site.sign_in("google", "first").await;
        assert_eq!(location(&fresh), "/app/overview");
        assert_eq!(sessions().await.unwrap(), before);
    }
}

async fn wait_for_customer_proof_write(boot: &PgPool) {
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE usename='fixture_runtime'
         AND query LIKE 'SELECT * FROM relay_hosted.complete_customer_proof(%'
         AND wait_event='advisory')",
    )
    .fetch_one(boot)
    .await
    .unwrap()
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn check_email_link(
    site: &Site,
    email_method: &str,
    session: &str,
    account: &Value,
    another_session: &str,
) {
    let csrf = account["csrf_token"].as_str().unwrap();
    assert_eq!(
        site.post(&format!("auth/customer/{email_method}/begin?purpose=link"))
            .header(header::COOKIE, session)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for subject in ["unverified-email", "stale-email", "missing-email-claims"] {
        let proof = site.start(email_method, Some((session, csrf))).await;
        let denied = site.callback(email_method, &proof, subject).await;
        assert_eq!(location(&denied), "/app/profile?login_link=denied#security");
        assert!(!denied.headers().contains_key(header::SET_COOKIE));
    }

    let proof = site.start(email_method, Some((session, csrf))).await;
    let other = site.callback(email_method, &proof, "email").await;
    let (ticket, earlier_confirmation) = link_receipt(&other);
    assert_eq!(
        site.finish_link(session, csrf, &ticket, earlier_confirmation)
            .await
            .status(),
        StatusCode::CONFLICT,
        "a separately approved subject with the same email cannot be merged"
    );

    let proof = site.start(email_method, Some((session, csrf))).await;
    let result = site.callback(email_method, &proof, "fresh-email").await;
    let (ticket, confirmation) = link_receipt(&result);
    for (browser_session, id, pending) in [
        (session, confirmation, json!("oidc")),
        (another_session, confirmation, Value::Null),
        (session, earlier_confirmation, Value::Null),
    ] {
        let status = site
            .get(&format!("account/login-methods?confirmation={id}"))
            .header(header::COOKIE, format!("{browser_session}; {ticket}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(status["data"]["pending"], pending);
        assert_eq!(status["data"]["linked"], json!(["google", "telegram"]));
        assert!(!status.to_string().contains("unused@example.test"));
    }
    let stale = site
        .finish_link(session, csrf, &ticket, earlier_confirmation)
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert!(!stale.headers().contains_key(header::SET_COOKIE));
    let linked = site
        .finish_link(session, csrf, &ticket, confirmation)
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(linked["data"]["linked"], "oidc");
    assert_eq!(
        site.finish_link(session, csrf, &ticket, confirmation)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let email = site.sign_in(email_method, "fresh-email").await;
    let via_email = site.account(&cookie(&email, SESSION)).await;
    assert_eq!(via_email["workspace_id"], account["workspace_id"]);
    assert_eq!(via_email["display_name"], "Мария 李");
    assert_eq!(via_email["email_name"], "unused");
    assert_eq!(via_email["password_reset_url"], PASSWORD_RESET);
    assert!(site.account(session).await["password_reset_url"].is_null());
}

async fn check_password_recovery(site: &Site, email_method: &str) {
    let signed_in = site.sign_in(email_method, "email").await;
    assert_eq!(location(&signed_in), "/app/overview");
    let session = cookie(&signed_in, SESSION);
    let account = site.account(&session).await;
    assert_eq!(account["password_reset_url"], PASSWORD_RESET);
    assert_eq!(account["email_name"], "unused");
    assert!(account["display_name"].is_null());

    let csrf = account["csrf_token"].as_str().unwrap();
    let proof = site.start("google", Some((&session, csrf))).await;
    let linked = site.callback("google", &proof, "linked-to-email").await;
    let (ticket, confirmation) = link_receipt(&linked);
    site.finish_link(&session, csrf, &ticket, confirmation)
        .await
        .error_for_status()
        .unwrap();
    let google = site.sign_in("google", "linked-to-email").await;
    let other = site.account(&cookie(&google, SESSION)).await;
    assert_eq!(other["workspace_id"], account["workspace_id"]);
    assert!(other["display_name"].is_null());
    assert!(other["password_reset_url"].is_null());
    assert!(other["email_name"].is_null());
    assert_eq!(
        site.account(&session).await["password_reset_url"],
        PASSWORD_RESET
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn enabling_email_preserves_the_stored_customer_realm() {
    use super::providers::select_realm;

    let cluster = cluster::Cluster::new();
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let origin = "https://relay.example.test";
    db::migrate(&boot, origin).await.unwrap();
    let id = Uuid::new_v4();
    let key = [42; 32];
    let settings = OidcSettings {
        id,
        issuer: "https://identity.example.test".into(),
        client_id: "relay-fixture".into(),
        authorization_endpoint: "https://identity.example.test/auth".into(),
        token_endpoint: "https://identity.example.test/token".into(),
        jwks_uri: "https://identity.example.test/jwks".into(),
        show_as_email: true,
        password_reset_url: None,
    };
    let email = oidc::Provider::new(settings.clone(), origin, &key).unwrap();
    let named = select_realm(&boot, origin, &key, Some(id), None)
        .await
        .unwrap();
    let write_realm = |realm: &Realm| {
        sqlx::query(
            "INSERT INTO relay_hosted.identity_providers (id, issuer, client_id, binding)
             VALUES ($1,$2,$3,$4) ON CONFLICT (id) DO UPDATE
             SET issuer=excluded.issuer,client_id=excluded.client_id,binding=excluded.binding",
        )
        .bind(realm.id)
        .bind(realm.issuer.clone())
        .bind(realm.client_id.clone())
        .bind(realm.binding.to_vec())
        .execute(&boot)
    };
    let fresh = select_realm(&boot, origin, &key, Some(id), Some(&email))
        .await
        .unwrap();
    assert_eq!(fresh.binding, named.binding);
    write_realm(&named).await.unwrap();
    for custom in [Some(&email), None, Some(&email)] {
        let active = select_realm(&boot, origin, &key, Some(id), custom)
            .await
            .unwrap();
        assert_eq!(active.id, named.id);
        assert_eq!(active.binding, named.binding);
        assert_eq!(active.issuer, named.issuer);
        assert_eq!(active.client_id, named.client_id);
    }
    let wrong_key = [43; 32];
    let wrong_email = oidc::Provider::new(settings, origin, &wrong_key).unwrap();
    assert!(
        select_realm(&boot, origin, &wrong_key, Some(id), Some(&wrong_email))
            .await
            .is_err()
    );

    // Preserve an installation that was originally bound to custom OIDC.
    let old = Realm {
        id,
        issuer: email.settings.issuer.clone(),
        client_id: email.settings.client_id.clone(),
        binding: email.binding,
    };
    write_realm(&old).await.unwrap();
    let active = select_realm(&boot, origin, &key, Some(id), Some(&email))
        .await
        .unwrap();
    assert_eq!(active.binding, old.binding);
    assert!(
        select_realm(&boot, origin, &key, Some(id), None)
            .await
            .is_err()
    );
}
