use super::*;
use crate::{db, test_cluster::Cluster, vault::ImportRoute};
use axum::body::Bytes;
use ring::{digest, hmac};
use sqlx::PgPool;
use tokio_rustls::rustls::crypto::ring as fixture_crypto;
mod device_intake;
mod direct_intake;
mod native;
#[path = "../../../../../crates/relay-core/src/test_support/oauth_peer.rs"]
mod oauth_peer;
#[path = "../../../../../crates/relay-core/src/test_support/oidc.rs"]
mod oidc;
mod partner_cases;
#[path = "../../../../../crates/relay-core/src/test_support/partner_device.rs"]
mod partner_device;
mod subscription_keys;

const ORIGIN: &str = "https://relay.example";
const SESSION: [u8; 32] = [24; 32];
const RETURN_URI: &str = "http://127.0.0.1:53218/oauth";
const VERTEX: &str =
    "https://aiplatform.googleapis.com/v1/projects/project-test/locations/global/publishers/google";

fn network() -> Network {
    serde_json::from_value(serde_json::json!({
        "huggingface_device":{"client_id":"fixture","ipv4":"1.1.1.1"},
        "vertex_auth_ipv4":"1.0.0.1"
    }))
    .unwrap()
}

fn partner_issuer(vault: Vault, provider: Provider, http: reqwest::Client) -> Vault {
    partner_with_mode(vault, provider, http, "standard")
}

fn partner_with_mode(vault: Vault, provider: Provider, http: reqwest::Client, mode: &str) -> Vault {
    use serde_json::json;
    let mut pins: HashMap<_, _> = provider
        .auth_hosts()
        .iter()
        .map(|&h| (h, "1.1.1.1"))
        .collect();
    if provider == Provider::Antigravity {
        pins.insert("cloudcode-pa.googleapis.com", "1.0.0.1");
    }
    let mut config: Network = serde_json::from_value(json!({
        "partner_oauth":[{"application":{
            "provider":provider,"login_mode":mode,
            "client_id":if provider == Provider::Devin { "" } else { "fixture" },
            "redirect_uri":provider.browser().then_some(RETURN_URI),
            "extra_usage_disabled":true,"verify_account":false
        },"pins":pins}]
    }))
    .unwrap();
    config.configure_auth().unwrap();
    let mut vault = vault.with_source_authorization(&config).unwrap();
    Arc::get_mut(&mut vault.grants)
        .unwrap()
        .partners
        .get_mut(&provider)
        .unwrap()
        .1 = http;
    vault
}

#[test]
fn pinned_issuers_and_typed_slots_cannot_be_interchanged() {
    let mut config = network();
    assert!(config.validate_auth().is_ok());
    assert!(!config.huggingface_device.as_ref().unwrap().include_profile);
    config.vertex_auth_ipv4 = Some(std::net::Ipv4Addr::LOCALHOST);
    assert!(config.validate_auth().is_err());
    let source = Uuid::new_v4();
    let expires = unix_time_ms() + 600_000;
    let secret = device::StoredGrant::encode(
        &source.to_string(),
        "fixture",
        "first",
        expires,
        "hf_oauth_test",
    )
    .unwrap();
    let frame = format!("{MAGIC}{expires}\n{}", secret.as_str());
    let raw = frame.as_bytes();
    assert!(Grant::parse(source, HF_ENDPOINT, raw).is_ok());
    assert!(Grant::parse(source, device::API_ROOT, raw).is_ok());
    assert!(Grant::parse(source, zenith_relay_core::providers::keys::HF_MESSAGES, raw).is_ok());
    assert!(
        Grant::parse(
            source,
            zenith_relay_core::providers::keys::OPENROUTER_MESSAGES,
            raw
        )
        .is_err()
    );
    assert!(Grant::parse(source, VERTEX, raw).is_err());
    assert!(Grant::parse(Uuid::new_v4(), HF_ENDPOINT, raw).is_err());
    assert!(Grant::parse(source, &format!("{HF_ENDPOINT}/extra"), raw).is_err());
    assert!(!crate::outbound::valid_metered_key(raw));
}

#[tokio::test]
async fn pinned_renewals_share_only_the_same_sealed_generation() {
    let issuers = Issuers::default();
    let old = issuers.cell([1; 32]).await.unwrap();
    let guard = old.lock().await;
    let same = issuers.cell([1; 32]).await.unwrap();
    assert!(same.try_lock().is_err());
    assert!(issuers.cell([2; 32]).await.unwrap().try_lock().is_ok());
    drop(guard);
    assert!(same.try_lock().is_ok());
}

async fn authorize(
    db: &PgPool,
    endpoint: &str,
    marker: &[u8],
    edit: Option<Uuid>,
) -> (Uuid, WebUpload) {
    let op = Uuid::new_v4();
    let verifier = [49; 32];
    let digest = digest::digest(&digest::SHA256, &verifier);
    let mac = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &verifier), marker);
    let result: String = if let Some(source) = edit {
        sqlx::query_scalar(
            "SELECT relay_hosted.approve_web_source_edit($1,$2,$3,'fixture',$4,$5,$6,$7,0,'keep')",
        )
        .bind(ORIGIN)
        .bind(SESSION.as_slice())
        .bind(op)
        .bind(endpoint)
        .bind(digest.as_ref())
        .bind(mac.as_ref())
        .bind(source)
        .fetch_one(db)
        .await
        .unwrap()
    } else {
        sqlx::query_scalar(
            "SELECT relay_hosted.approve_web_source($1,$2,$3,'fixture',$4,
                CASE WHEN $4 LIKE 'urn:%' THEN ARRAY[]::text[] ELSE ARRAY['model'] END,false,$5,$6)",
        ).bind(ORIGIN).bind(SESSION.as_slice()).bind(op).bind(endpoint)
            .bind(digest.as_ref()).bind(mac.as_ref()).fetch_one(db).await.unwrap()
    };
    assert_eq!(result, "approved");
    (
        op,
        WebUpload::new(Zeroizing::new(verifier), Bytes::copy_from_slice(marker)),
    )
}

async fn fixture() -> (Cluster, PgPool, Vault) {
    workspace_fixture(false).await
}

async fn workspace_fixture(strict: bool) -> (Cluster, PgPool, Vault) {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&admin, ORIGIN).await.unwrap();
    if !strict {
        // Existing intake scenarios cover a previously claimed installation.
        sqlx::query("UPDATE relay_hosted.desktop_auth_policy SET strict=false")
            .execute(&admin)
            .await
            .unwrap();
    }
    let vault = Vault::local_fixture(&cluster, &admin, ORIGIN)
        .await
        .with_source_authorization(&network())
        .unwrap();
    let owner = Uuid::new_v4();
    let key = [18u8; 32];
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT relay_hosted.bind_first_owner($1,1,$2,$3,$4,'{\"cred\":{\"counter\":0}}',9223372036854775807)",
    ).bind(vault.installation).bind(ORIGIN).bind(owner).bind(key.as_slice())
        .fetch_one(&admin).await.unwrap());
    sqlx::query("INSERT INTO relay_hosted.admin_sessions
        SELECT $1,$2,$3,authorization_epoch,1,now()-interval '3 minutes',now(),now()+interval '8 hours'
        FROM relay_hosted.installations WHERE id=$4")
        .bind(SESSION.as_slice()).bind(owner).bind(key.as_slice()).bind(vault.installation)
        .execute(&admin).await.unwrap();
    (cluster, admin, vault)
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn transfer_paths_reject_invalid_ids_before_reading_an_upload() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let (_cluster, _admin, vault) = fixture().await;
    let router = crate::transfers::router(ORIGIN, vault).await.unwrap();
    for path in ["intake", "proxies"] {
        for (id, expected) in [
            ("private-canary".into(), 400),
            (Uuid::new_v4().to_string(), 401),
        ] {
            let request = Request::post(format!("/api/hosted/v1/transfer/{path}/{id}"))
                .body(Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected);
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert!(!reply.to_string().contains(&id));
            if expected == 400 {
                assert_eq!(reply["error"]["code"], "invalid_path_id");
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn a_pinned_device_issuer_requests_profile_only_when_explicitly_configured() {
    let (_cluster, _admin, vault) = fixture().await;
    assert!(!vault.device_issuer().unwrap().2);
    let mut opted_in = network();
    opted_in
        .huggingface_device
        .as_mut()
        .unwrap()
        .include_profile = true;
    let vault = vault.with_source_authorization(&opted_in).unwrap();
    assert!(vault.device_issuer().unwrap().2);
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn a_vault_writer_cannot_reassign_or_erase_verified_owners() {
    let (cluster, admin, vault) = fixture().await;
    let root = cluster.temp.path().join("vault");
    let key = cluster.temp.path().join("key");
    for privilege in [
        "GRANT UPDATE (capacity_tag) ON relay_hosted.source_grant_capacity TO test_vault",
        "GRANT DELETE ON relay_hosted.source_grant_capacity TO test_vault",
        "GRANT TRUNCATE ON relay_hosted.source_grant_capacity TO test_vault",
    ] {
        sqlx::query(privilege).execute(&admin).await.unwrap();
        assert!(matches!(
            Vault::open(&vault.pool, ORIGIN, &root, &key).await,
            Err(Error::Role)
        ));
        sqlx::query("REVOKE UPDATE (capacity_tag), DELETE, TRUNCATE ON relay_hosted.source_grant_capacity FROM test_vault")
            .execute(&admin).await.unwrap();
        assert!(Vault::open(&vault.pool, ORIGIN, &root, &key).await.is_ok());
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn one_verified_owner_cannot_gain_a_second_weight_through_another_protocol() {
    let (_cluster, admin, vault) = fixture().await;
    let (a, first) = authorize(&admin, HF_ENDPOINT, WebUpload::HUGGINGFACE, None).await;
    let (b, second) = authorize(&admin, device::API_ROOT, WebUpload::HUGGINGFACE, None).await;
    let x = vault.grant_target(ORIGIN, a, &first).await.unwrap().source;
    let y = vault.grant_target(ORIGIN, b, &second).await.unwrap().source;
    assert_ne!(x, y);
    let expiry = unix_time_ms() + 600_000;
    let make = |id: Uuid, token| {
        device::StoredGrant::encode(
            &id.to_string(),
            "fixture",
            "synthetic-subject",
            expiry,
            token,
        )
        .unwrap()
    };
    let left = make(x, "hf_oauth_first");
    let right = make(y, "hf_oauth_second");
    let (one, two) = tokio::join!(
        vault.commit_grant(ORIGIN, a, &first, expiry, &left),
        vault.commit_grant(ORIGIN, b, &second, expiry, &right),
    );
    let (owner, other) = match (one, two) {
        (Ok(Some(id)), Err(Error::Conflict)) if id == x => (x, y),
        (Err(Error::Conflict), Ok(Some(id))) if id == y => (y, x),
        _ => panic!("expected one resource owner"),
    };
    let count = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.source_grant_capacity")
            .fetch_one(&admin)
            .await
            .unwrap()
    };
    assert_eq!(count().await, 1);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM relay_hosted.connection_secret_slots WHERE connection_id=$1)",
    ).bind(other).fetch_one(&admin).await.unwrap());
    vault.revoke(owner, Purpose::Provider, 1).await.unwrap();
    assert_eq!(count().await, 0);
    let (op, upload) = authorize(&admin, HF_ENDPOINT, WebUpload::HUGGINGFACE, None).await;
    let z = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let fresh = make(z, "hf_oauth_again");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expiry, &fresh)
            .await,
        Ok(Some(z))
    );
    assert_eq!(count().await, 1);
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn direct_grants_have_an_owner_fence_and_reauthentication_is_atomic() {
    let (cluster, admin, vault) = fixture().await;
    for endpoint in [
        VERTEX.to_string(),
        VERTEX.replace("global", "us-central1"),
        VERTEX.replace("googleapis.com", "googleapis.com.test"),
        VERTEX
            .replace("aiplatform.", "eu-west1-aiplatform.")
            .replace("global", "eu-west1"),
        VERTEX
            .replace("aiplatform.", "aiplatform.us.rep.")
            .replace("global", "us"),
        VERTEX.replace("project-test", "../fixture"),
    ] {
        let wire: Option<String> = sqlx::query_scalar("SELECT relay_hosted.text_endpoint_wire($1)")
            .bind(&endpoint)
            .fetch_one(&admin)
            .await
            .unwrap();
        assert_eq!(
            wire.as_deref() == Some("gemini"),
            vertex_endpoint(&endpoint)
        );
    }
    let (op, upload) = authorize(&admin, VERTEX, WebUpload::VERTEX, None).await;
    let vertex = vault.grant_target(ORIGIN, op, &upload).await.unwrap();
    assert_eq!(vertex.endpoint, VERTEX);
    assert_eq!(
        vault.vertex_upload(ORIGIN, op, &upload).await.err(),
        Some(Error::Invalid)
    );
    let (op, upload) = authorize(&admin, VERTEX, b"static\n", None).await;
    assert_eq!(
        vault.commit_web_source(ORIGIN, op, &upload).await,
        Err(Error::Invalid)
    );
    for endpoint in [
        device::API_ROOT,
        zenith_relay_core::providers::keys::HF_MESSAGES,
    ] {
        let (op, upload) = authorize(&admin, endpoint, WebUpload::HUGGINGFACE, None).await;
        let approved = vault.grant_target(ORIGIN, op, &upload).await.unwrap();
        assert_eq!(approved.endpoint, endpoint);
    }
    let (op, upload) = authorize(&admin, HF_ENDPOINT, WebUpload::HUGGINGFACE, None).await;
    let source = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let expires = unix_time_ms() + 600_000;
    let make = |subject, token| {
        device::StoredGrant::encode(&source.to_string(), "fixture", subject, expires, token)
            .unwrap()
    };
    let payload = make("first", "hf_oauth_fixture");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &payload)
            .await,
        Ok(Some(source))
    );
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &payload)
            .await,
        Err(Error::Stale)
    );
    let first = vault
        .read_source(source, HF_ENDPOINT, 1, None)
        .await
        .unwrap()
        .provider;
    assert!(
        vault
            .provision_api(Uuid::new_v4(), Uuid::new_v4(), &first, ImportRoute::Direct)
            .await
            .is_err()
    );
    assert!(
        vault
            .source_bearer(source, VERTEX, 1, &first, false)
            .await
            .is_err()
    );
    assert!(
        vault
            .source_bearer(source, HF_ENDPOINT, 1, &first, true)
            .await
            .is_err()
    );
    let (op, upload) = authorize(&admin, HF_ENDPOINT, b"static\n", Some(source)).await;
    assert_eq!(
        vault.commit_web_source(ORIGIN, op, &upload).await,
        Err(Error::Conflict)
    );
    let mut other_app = network();
    other_app.huggingface_device.as_mut().unwrap().client_id = "other-app".into();
    let other = vault.clone().with_source_authorization(&other_app).unwrap();
    assert!(
        other
            .source_bearer(source, HF_ENDPOINT, 1, &first, false)
            .await
            .is_err()
    );
    let (op, upload) = authorize(&admin, HF_ENDPOINT, WebUpload::HUGGINGFACE, Some(source)).await;
    let foreign = make("other", "hf_oauth_other");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &foreign)
            .await,
        Err(Error::Conflict)
    );
    let next = make("first", "hf_oauth_next");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &next)
            .await,
        Ok(Some(source))
    );
    let reopened = Vault::open(
        &vault.pool,
        ORIGIN,
        &cluster.temp.path().join("vault"),
        &cluster.temp.path().join("key"),
    )
    .await
    .unwrap()
    .with_source_authorization(&network())
    .unwrap();
    assert!(
        reopened
            .read_source(source, HF_ENDPOINT, 1, None)
            .await
            .is_err()
    );
    let raw = reopened
        .read_source(source, HF_ENDPOINT, 2, None)
        .await
        .unwrap()
        .provider;
    assert!(
        reopened
            .source_bearer(source, HF_ENDPOINT, 2, &raw, false)
            .await
            .is_ok_and(|(token, plan)| plan.is_none() && token.as_str() == "hf_oauth_next")
    );

    let url = "https://openrouter.ai/api/v1";
    let (op, upload) = authorize(&admin, url, WebUpload::OPENROUTER, None).await;
    assert!(
        vault
            .openrouter_permit(ORIGIN, op, &upload, true)
            .await
            .is_ok()
    );
    let source = vault
        .commit_openrouter(ORIGIN, op, &upload, "sk-or-fixture")
        .await
        .unwrap()
        .unwrap();
    let (op, upload) = authorize(
        &admin,
        &format!("{url}/messages"),
        WebUpload::OPENROUTER,
        Some(source),
    )
    .await;
    assert!(
        vault
            .openrouter_permit(ORIGIN, op, &upload, true)
            .await
            .is_err()
    );
    let (op, upload) = authorize(&admin, url, WebUpload::OPENROUTER, Some(source)).await;
    assert!(
        vault
            .openrouter_permit(ORIGIN, op, &upload, false)
            .await
            .is_ok()
    );
    assert!(
        vault
            .openrouter_permit(ORIGIN, op, &upload, true)
            .await
            .is_ok()
    );
    assert!(
        vault
            .openrouter_permit(ORIGIN, op, &upload, true)
            .await
            .is_err()
    );
    assert_eq!(
        vault
            .commit_openrouter(ORIGIN, op, &upload, "sk-or-next")
            .await,
        Ok(Some(source))
    );
    assert!(reopened.read_source(source, url, 1, None).await.is_err());
    assert!(
        reopened
            .read_source(source, url, 2, None)
            .await
            .is_ok_and(|s| s.provider.as_slice() == b"sk-or-next")
    );
}

fn service_grant(id: Uuid, expires: u64, token: &str) -> String {
    serde_json::json!({
        "source":id, "expires":expires, "token":token, "location":"global",
        "account":{
            "type":"service_account", "project_id":"project-test",
            "client_id":"123456", "client_email":"fixture@project-test.iam.gserviceaccount.com",
            "private_key_id":"abcd", "private_key":"-----BEGIN PRIVATE KEY-----\ninvalid",
            "token_uri":"https://oauth2.googleapis.com/token"
        }
    })
    .to_string()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn a_vertex_document_label_cannot_multiply_the_authenticated_issuer() {
    let (_cluster, admin, vault) = fixture().await;
    let expires = unix_time_ms() + 600_000;
    let (op, upload) = authorize(&admin, VERTEX, WebUpload::VERTEX, None).await;
    let first = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let grant = service_grant(first, expires, "first-fixture");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &grant)
            .await,
        Ok(Some(first))
    );

    let (op, upload) = authorize(&admin, VERTEX, WebUpload::VERTEX, None).await;
    let other = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    assert_ne!(first, other);
    let mut alias: serde_json::Value =
        serde_json::from_str(&service_grant(other, expires, "other-fixture")).unwrap();
    alias["account"]["client_id"] = "777777".into();
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &alias.to_string())
            .await,
        Err(Error::Conflict),
    );
    assert!(vault.read_source(other, VERTEX, 1, None).await.is_err());
    assert!(vault.read_source(first, VERTEX, 1, None).await.is_ok());
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn concurrent_vault_readers_share_one_renewal_and_never_revive_a_deleted_grant() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_cluster, admin, vault) = fixture().await;
    let (op, upload) = authorize(&admin, VERTEX, WebUpload::VERTEX, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let expires = unix_time_ms() + 20_000;
    let grant = service_grant(id, expires, "old-fixture");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expires, &grant)
            .await,
        Ok(Some(id))
    );
    let raw = vault
        .read_source(id, VERTEX, 1, None)
        .await
        .unwrap()
        .provider;
    let binding = renewal::Binding::new(id, VERTEX, 1, &raw);
    let reader = || vault.clone().with_source_authorization(&network()).unwrap();
    let calls = AtomicUsize::new(0);
    let issue = async |_: vertex::StoredGrant| {
        calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(70)).await;
        let until = unix_time_ms() + 600_000;
        vertex::StoredGrant::read(
            &id.to_string(),
            VERTEX,
            until,
            &service_grant(id, until, "fresh-fixture"),
        )
        .ok_or(Error::Invalid)
    };
    // Simulate a vault process exiting during the exchange. Dropping its
    // future must not give a competing reader permission to issue immediately.
    let orphan = reader();
    let (started, held) = tokio::sync::oneshot::channel();
    {
        let stalled = binding.access(&orphan, &raw, async move |_| {
            started.send(()).unwrap();
            std::future::pending().await
        });
        tokio::select! {
            _ = stalled => panic!("lost the first renewal lease"),
            sent = held => sent.unwrap(),
        }
    }
    let expire = async || {
        assert_eq!(
            sqlx::query(
                "UPDATE relay_hosted.vertex_renewals SET retry_after=clock_timestamp()
             WHERE connection_id=$1 AND retry_after>clock_timestamp()",
            )
            .bind(id)
            .execute(&admin)
            .await
            .unwrap()
            .rows_affected(),
            1
        );
    };
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            binding.access(&reader(), &raw, &issue),
        )
        .await
        .is_err()
    );
    expire().await;
    let failed = binding
        .access(&reader(), &raw, async |_| Err(Error::Storage))
        .await;
    assert_eq!(failed.err(), Some(Error::Storage));
    assert_eq!(
        binding.access(&reader(), &raw, &issue).await.err(),
        Some(Error::Storage)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    expire().await;
    let other = reader();
    let (a, b) = tokio::join!(
        binding.access(&vault, &raw, &issue),
        binding.access(&other, &raw, &issue)
    );
    for token in [a, b, binding.access(&reader(), &raw, &issue).await] {
        assert_eq!(token.unwrap().as_str(), "fresh-fixture");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let frame: Vec<u8> = sqlx::query_scalar(
        "SELECT ciphertext FROM relay_hosted.vertex_renewals WHERE connection_id=$1",
    )
    .bind(id)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(!frame.windows(13).any(|v| v == b"fresh-fixture"));
    sqlx::query(
        "UPDATE relay_hosted.vertex_renewals SET expires_ms=expires_ms+1 WHERE connection_id=$1",
    )
    .bind(id)
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(
        binding.access(&reader(), &raw, &issue).await.err(),
        Some(Error::Storage)
    );
    sqlx::query("UPDATE relay_hosted.vertex_renewals SET expires_ms=1 WHERE connection_id=$1")
        .bind(id)
        .execute(&admin)
        .await
        .unwrap();
    let revoked = binding
        .access(&reader(), &raw, async |g| {
            vault.revoke(id, Purpose::Provider, 1).await?;
            issue(g).await
        })
        .await;
    assert_eq!(revoked.err(), Some(Error::Stale));
    assert!(vault.read_source(id, VERTEX, 1, None).await.is_err());
    assert_eq!(
        binding.access(&reader(), &raw, &issue).await.err(),
        Some(Error::Stale)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
