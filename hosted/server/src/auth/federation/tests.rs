use super::*;
use crate::{fixture_files, identity::oidc::Wire, setup, test_cluster as cluster};
use axum::Json;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use openssl::rsa::Rsa;
use serde_json::Value;
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

mod policy;

const SECRET: &str = "disposable-fixture-secret";
const GOOGLE: &str = "fixture.apps.googleusercontent.com";
const TELEGRAM: &str = "123456";

#[test]
fn cancelling_the_owner_attempt_invalidates_its_unconsumed_finish_ticket() {
    let federation = Federation::default();
    let token = |n| Token::new([n; 32]);
    for n in [1, 2] {
        let start = federation
            .attempts
            .start(None, token(n), Instant::now)
            .unwrap();
        let flow = Flow {
            method: Method::Google,
            intent: Intent::SignIn(
                Login {
                    owner_id: Uuid::nil(),
                    link_id: Uuid::nil(),
                    epochs: signin::Epochs {
                        installation_epoch: 1,
                        user_epoch: 1,
                        login_revision: 1,
                        deadline_ms: 0,
                    },
                },
                "/admin/overview".into(),
            ),
        };
        assert!(start.issue(
            Instant::now,
            token(n + 2),
            attempts::OidcExchange {
                nonce: Nonce::new("fixture".into()),
                verifier: oidc::PkceCodeVerifier::new("fixture".into()),
            },
            flow,
            false,
        ));
        let (pending, _permit) = federation
            .attempts
            .claim(&start.cookie, &token(n + 2), true, Instant::now)
            .ok()
            .unwrap();
        federation.verified.lock().unwrap().insert(
            *token(n + 4),
            Verified {
                flow: pending.context,
                subject: [3; 32],
                fence: pending.fence,
            },
        );
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        format!("{OIDC}={}", hex::encode(token(1).as_ref()))
            .parse()
            .unwrap(),
    );
    assert!(federation.cancel_attempt(&headers));
    assert!(federation.take_verified(&token(5)).is_none());
    assert!(federation.take_verified(&token(6)).is_some());
    assert!(federation.take_verified(&token(6)).is_none());
}

struct Issuer {
    origin: String,
    key: EncodingKey,
    keys: Value,
}

async fn exchange(
    State(issuer): State<Arc<Issuer>>,
    Path(provider): Path<String>,
    h: HeaderMap,
    body: String,
) -> Response {
    let Ok(f) = serde_urlencoded::from_str::<HashMap<String, String>>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let google = provider == "google";
    let client = if google { GOOGLE } else { TELEGRAM };
    let (Some(code), Some(pkce)) = (f.get("code"), f.get("code_verifier")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let parts: Vec<_> = code.split('.').collect();
    let basic = format!("Basic {}", STANDARD.encode(format!("{client}:{SECRET}")));
    let challenge =
        URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, pkce.as_bytes()));
    if parts.len() != 3
        || parts[1] != challenge
        || f.get("client_id").map(String::as_str) != Some(client)
        || f.get("grant_type").map(String::as_str) != Some("authorization_code")
        || f.get("redirect_uri")
            != Some(&format!(
                "{}/api/hosted/v1/auth/admin/{provider}/callback",
                issuer.origin
            ))
        || if google {
            f.get("client_secret").map(String::as_str) != Some(SECRET)
                || h.contains_key(header::AUTHORIZATION)
        } else {
            f.contains_key("client_secret") || browser::one(&h, "authorization") != Some(&basic)
        }
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let iss = match (parts[0], google) {
        ("issuer", _) => "https://other.example",
        (_, true) => "https://accounts.google.com",
        _ => "https://oauth.telegram.org",
    };
    let mut claims = json!({"iss":iss, "aud":if parts[0] == "audience" { "other-client" } else { client },
        "sub":if parts[0] == "subject" { "another-principal" } else { "same-display-name" },
        "iat":now,"exp":now+120,"email":"shared-fixture@example.test"});
    if google {
        claims["nonce"] = json!(if parts[0] == "nonce" {
            "wrong"
        } else {
            parts[2]
        });
    }
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    Json(json!({"id_token":encode(&header, &claims, &issuer.key).unwrap()})).into_response()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, built Hosted web and Chromium"]
async fn linked_owner_methods_share_totp_and_recovery_policy() {
    let c = cluster::Cluster::new();
    let admin = sqlx::PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    c.create_logins(
        &admin,
        &["fixture_runtime", "fixture_setup", "fixture_recovery"],
    )
    .await;
    let port = cluster::port();
    let origin = format!("http://localhost:{port}");
    let config = Config::parse(
        &include_str!("../../../config.example.toml").replace("1443", &port.to_string()),
    )
    .unwrap();
    db::migrate(&admin, &origin).await.unwrap();
    sqlx::raw_sql("GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime, fixture_setup, fixture_recovery;
        GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime,fixture_setup,fixture_recovery;
        GRANT SELECT ON relay_hosted.pending_owner TO fixture_setup;
        GRANT EXECUTE ON FUNCTION relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint) TO fixture_setup;")
        .execute(&admin).await.unwrap();
    for grants in [
        include_str!("../../../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime"),
        include_str!("../../../owner-recovery-grants.sql")
            .replace(":\"recovery_role\"", "fixture_recovery"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
            .execute(&admin)
            .await
            .unwrap();
    }
    let setup_pool = db::connect(&config, &c.dsn("fixture_setup")).await.unwrap();
    let runtime = db::connect(&config, &c.dsn("fixture_runtime"))
        .await
        .unwrap();
    db::check_runtime(&runtime, &origin).await.unwrap();

    let web = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist = std::env::var_os("RELAY_HOSTED_TEST_WEB")
        .filter(|path| path != "1")
        .map_or_else(|| web.join("dist"), std::path::PathBuf::from);
    assert!(
        dist.is_absolute() && dist.join("index.html").is_file(),
        "build Hosted web first"
    );
    let private = fixture_files::private_root();
    let setup = setup::run(
        &config,
        &setup_pool,
        &dist,
        private.path(),
        setup::OwnerOperation::Setup,
    );
    let serve = async {
        let code = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if fs::read_dir(private.path()).unwrap().next().is_some() {
                    let code = fixture_files::setup_code(private.path());
                    if fs::metadata(&code).unwrap().len() == 64 {
                        break code;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let mut browser = Command::new("bun")
            .current_dir(&web)
            .args(["tests/integration/owner-passkey.mjs", &origin])
            .arg(code)
            .arg("owner-federation")
            .spawn()
            .unwrap();
        let result = run_fixture(&config, &origin, &dist, runtime, &mut browser).await;
        let _ = browser.kill();
        let _ = browser.wait();
        result
    };
    let (setup, result) = tokio::join!(setup, serve);
    setup.unwrap();
    result.unwrap();

    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM relay_hosted.owner_identity_links WHERE provider='telegram'),
        (SELECT count(*) FROM relay_hosted.owner_identity_changes WHERE action='linked'),
        (SELECT count(*) FROM relay_hosted.owner_identity_changes WHERE action='unlinked')",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(counts, (0, 2, 1));
    let recovery = db::connect(&config, &c.dsn("fixture_recovery"))
        .await
        .unwrap();
    let allow = sqlx::query_as::<_, (Uuid, Uuid, i64, i64, i64)>("SELECT i.id,i.owner_user_id,i.authorization_epoch,
        u.authorization_epoch,s.revision FROM relay_hosted.installations i JOIN relay_hosted.service_control s
        ON s.installation_id=i.id JOIN relay_hosted.users u ON u.id=i.owner_user_id").fetch_one(&admin).await.unwrap();
    let recovered: bool = sqlx::query_scalar(
        "SELECT relay_hosted.replace_owner_passkey($1,$2,$3,$4,$5,$6,$7,$8,$9,
        floor(extract(epoch FROM clock_timestamp())*1000)::bigint+60000)",
    )
    .bind(allow.0)
    .bind(&origin)
    .bind(Uuid::new_v4())
    .bind(allow.2)
    .bind(allow.1)
    .bind(allow.3)
    .bind(allow.4)
    .bind([17_u8; 32].as_slice())
    .bind(json!({"cred":{"counter":0}}))
    .fetch_one(&recovery)
    .await
    .unwrap();
    assert!(recovered);
    let remaining: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM relay_hosted.owner_identity_links),
        (SELECT count(*) FROM relay_hosted.owner_totp_factors),(SELECT count(*) FROM relay_hosted.admin_sessions)")
        .fetch_one(&admin).await.unwrap();
    assert_eq!(remaining, (0, 0, 0));
}

async fn run_fixture(
    config: &Config,
    origin: &str,
    dist: &FilePath,
    pool: sqlx::PgPool,
    browser: &mut std::process::Child,
) -> Result<(), &'static str> {
    let listener = TcpListener::bind(config.server.bind).await;
    let listener = match listener {
        Ok(listener) => listener,
        Err(_) => {
            // Wait for first-owner setup to relinquish this exact listener.
            tokio::time::timeout(Duration::from_secs(25), async {
                loop {
                    if let Ok(listener) = TcpListener::bind(config.server.bind).await {
                        break listener;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .map_err(|_| "setup listener did not stop")?
        }
    };
    let (auth, oidc, issuer) = fixture_providers(config, origin).await;
    let app = http::router(
        http::StateData {
            pool,
            origin: origin.into(),
            display_name: "Relay".into(),
            logo: None,
            landing_activity: false,
            policies: config.policies.clone(),
            public_pricing: Default::default(),
            capture: None,
            auth: Some(auth),
            customer: None,
        },
        Some(dist),
    )
    .unwrap();
    tokio::select! {
        _ = axum::serve(listener, app) => Err("owner dashboard stopped"),
        _ = axum::serve(oidc, issuer) => Err("fixture issuer stopped"),
        r = tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                if let Some(status) = browser.try_wait().unwrap() { return status.success(); }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }) => match r { Ok(true) => Ok(()), Ok(false) => Err("federation browser failed"), Err(_) => Err("federation browser timed out") },
    }
}

async fn fixture_providers(config: &Config, origin: &str) -> (Admin, TcpListener, Router) {
    let rsa = Rsa::generate(2048).unwrap();
    let issuer = Arc::new(Issuer {
        origin: origin.into(),
        key: EncodingKey::from_rsa_der(&rsa.private_key_to_der().unwrap()),
        keys: json!({"keys":[{"kty":"RSA","kid":"fixture","alg":"RS256",
            "n":URL_SAFE_NO_PAD.encode(rsa.n().to_vec()),"e":URL_SAFE_NO_PAD.encode(rsa.e().to_vec())}]}),
    });
    let oidc = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", oidc.local_addr().unwrap());
    let issuer = Router::new()
        .route("/{provider}/token", post(exchange))
        .route(
            "/jwks",
            get(|State(issuer): State<Arc<Issuer>>| async move { Json(issuer.keys.clone()) }),
        )
        .with_state(issuer);
    let mut auth = Admin::new(
        config,
        webauthn(config).unwrap().unwrap(),
        Federation::default(),
        Some(totp::Key::fixture()),
    )
    .unwrap();
    for (method, client) in [(Method::Google, GOOGLE), (Method::Telegram, TELEGRAM)] {
        let mut registration = method.registration(client);
        registration.token_endpoint = format!("{endpoint}/{}/token", method.name());
        registration.jwks_uri = format!("{endpoint}/jwks");
        let secret = Zeroizing::new(SECRET.into());
        let transport = Wire::new(
            registration,
            format!(
                "{origin}/api/hosted/v1/auth/admin/{}/callback",
                method.name()
            ),
            method.token_auth(secret),
        )
        .unwrap();
        auth.federation.providers.push(Provider::new(
            method,
            transport,
            origin,
            hmac::Key::new(hmac::HMAC_SHA256, &[91; 32]),
        ));
    }
    (auth, oidc, issuer)
}

#[cfg(feature = "caddy-tests")]
pub(crate) async fn linked_owner_fixture(
    config: &Config,
    db: &sqlx::PgPool,
    owner: Uuid,
) -> (Admin, TcpListener, Router, totp_rs::Totp) {
    let origin = &config.server.public_origin;
    let (auth, listener, issuer) = fixture_providers(config, origin).await;
    let provider = auth.federation.provider(Method::Google).unwrap();
    sqlx::query("INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag) VALUES($1,'google',$2,$3)")
        .bind(owner).bind(provider.binding.as_slice()).bind(provider.subject_tag("same-display-name").as_slice())
        .execute(db).await.unwrap();
    let totp = fixture_factor(db, &auth, origin, owner).await;
    (auth, listener, issuer, totp)
}

async fn fixture_factor(
    db: &sqlx::PgPool,
    auth: &Admin,
    origin: &str,
    owner: Uuid,
) -> totp_rs::Totp {
    let seed = b"federation-test-seed";
    let factor = Uuid::new_v4();
    let sealed = auth
        .totp
        .as_ref()
        .unwrap()
        .seal(origin, owner, factor, seed)
        .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.owner_totp_factors(owner_id,id,sealed_seed,last_step,window_started_at,window_attempts)
         VALUES($1,$2,$3,0,clock_timestamp(),0)",
    )
    .bind(owner)
    .bind(factor)
    .bind(sealed)
    .execute(db)
    .await
    .unwrap();
    crate::authenticator::verifier(seed).unwrap()
}
