//! The real transfer routes must bind the receipt to the credential that is
//! subsequently opened for discovery and generation, including after restart.
use super::*;
use axum::http::StatusCode;
use device_intake::{intake, use_saved_grant};
use serde_json::{Value, json};
use std::time::Duration;
use zenith_relay_core::providers::openrouter::API_ROOT;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn strict_worker_requires_live_desktop_approval_for_each_login_step() {
    let (_cluster, db, vault) = workspace_fixture(true).await;
    let (http, offline) = oauth_peer::peer(vec![]).await;
    let vault = partner_issuer(vault, Provider::Devin, http);
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO relay_hosted.trusted_desktops
        (id, installation_id, owner_id, installation_epoch, owner_epoch, public_key)
        SELECT $1,$2,user_id,installation_epoch,user_epoch,$3 FROM relay_hosted.admin_sessions WHERE verifier=$4")
        .bind(grant).bind(vault.installation).bind([42u8; 32].as_slice()).bind(SESSION.as_slice())
        .execute(&db).await.unwrap();
    let bind = |op| {
        sqlx::query_scalar::<_, bool>(
        "SELECT relay_hosted.bind_desktop_upload($1,session_tag,$2,operation_id,false,verifier_digest,payload_mac)
         FROM relay_hosted.web_source_intakes WHERE operation_id=$3")
        .bind(ORIGIN).bind(grant).bind(op).fetch_one(&db)
    };
    let marker = b"fixture-private-key\n";
    let endpoint = "https://compatible.example.test/v1";
    let (op, _) = authorize(&db, endpoint, marker, None).await;
    intake(&worker, op, marker, "", StatusCode::CONFLICT).await;
    assert!(bind(op).await.unwrap());
    let receipt = intake(&worker, op, marker, "", StatusCode::OK).await;
    assert_eq!(receipt["state"], "saved");
    let login = b"Zenith Relay Partner cognition.devin_pkce v1\n";
    let devin = Provider::Devin.hosted_endpoint().unwrap();
    let (operation, _) = authorize(&db, &devin, login, None).await;
    intake(&worker, operation, login, "", StatusCode::UNAUTHORIZED).await;
    assert!(bind(operation).await.unwrap());
    let started = intake(&worker, operation, login, "", StatusCode::OK).await;
    assert_eq!(started["authorization"]["flow"], "browser");
    let attempt = started["authorization"]["attemptId"].as_str().unwrap();
    let (pending, _) = authorize(&db, endpoint, marker, None).await;
    assert!(bind(pending).await.unwrap());
    sqlx::query(
        "UPDATE relay_hosted.trusted_desktops SET revoked_at=clock_timestamp() WHERE id=$1",
    )
    .bind(grant)
    .execute(&db)
    .await
    .unwrap();
    intake(&worker, pending, marker, "", StatusCode::CONFLICT).await;
    intake(&worker, operation, login, attempt, StatusCode::UNAUTHORIZED).await;
    assert!(offline.await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn every_metered_route_reopens_with_its_own_key_and_never_inherits_a_partner_grant() {
    use zenith_relay_core::{WireApi, providers::keys::KeyConnector};
    let (cluster, db, vault) = fixture().await;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let mut endpoints: Vec<_> = crate::outbound::key_connectors()
        .into_iter()
        .map(|route| (route.endpoint, Some(route.connector)))
        .collect();
    assert_eq!(endpoints.len(), 27);
    endpoints.push(("https://compatible.example.test/v1".to_owned(), None));
    let mut saved = Vec::new();
    for (endpoint, connector) in endpoints {
        let token = format!("fixture-private-{}", Uuid::new_v4());
        let upload = format!("{token}\n");
        let (op, _) = authorize(&db, &endpoint, upload.as_bytes(), None).await;
        let receipt = intake(&worker, op, upload.as_bytes(), "", StatusCode::OK).await;
        assert_eq!(receipt["state"], "saved");
        assert!(receipt.get("grant_info").is_none());
        let id: Uuid = serde_json::from_value(receipt["source_id"].clone()).unwrap();
        saved.push((id, endpoint, connector, token));
    }
    drop(worker);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.source_grant_capacity")
            .fetch_one(&db)
            .await
            .unwrap(),
        0
    );
    // No issuer is configured after restart. In particular, the same URL
    // may serve Claude, Grok, Muse, Ultra or HF grants on other installations.
    let reader = Vault::open(
        &vault.pool,
        ORIGIN,
        &cluster.temp.path().join("vault"),
        &cluster.temp.path().join("key"),
    )
    .await
    .unwrap();
    for (id, endpoint, connector, token) in saved {
        let (source, mut transport) =
            device_intake::saved_route(&reader, id, &endpoint, false, "model").await;
        let wire = source.wire_api;
        let steps = native::metered(&endpoint, wire);
        let (http, peer) = oauth_peer::serve_bytes(steps, "").await;
        transport.client = http;
        let catalog = transport
            .catalog(&source)
            .await
            .unwrap_or_else(|_| panic!("catalog: {endpoint}"));
        assert_eq!(catalog.models, ["model"], "{endpoint}");
        device_intake::send_once(source, &transport, "model").await;
        let expected = match (connector, wire) {
            (Some(KeyConnector::Gemini), _) => format!("x-goog-api-key: {token}"),
            (Some(KeyConnector::Anthropic | KeyConnector::Minimax), WireApi::Messages) => {
                format!("x-api-key: {token}")
            }
            _ => format!("authorization: Bearer {token}"),
        };
        for call in peer.await.unwrap() {
            assert!(
                call.headers
                    .lines()
                    .any(|h| h.eq_ignore_ascii_case(&expected)),
                "{endpoint}"
            );
            assert_eq!(call.headers.matches("fixture-private-").count(), 1);
            assert!(!call.headers.contains("oauth-"));
            assert!(!String::from_utf8_lossy(&call.body).contains("fixture-private"));
        }
        reader.revoke(id, Purpose::Provider, 1).await.unwrap();
        assert!(reader.read_source(id, &endpoint, 1, None).await.is_err());
    }
}

async fn reopen_and_use(
    cluster: &Cluster,
    vault: &Vault,
    saved: Value,
    endpoint: &str,
    expected: &str,
) -> Uuid {
    assert_eq!(saved["state"], "saved");
    let id: Uuid = serde_json::from_value(saved["source_id"].clone()).unwrap();
    let (offline, no_refresh) = oauth_peer::peer(vec![]).await;
    let mut reopened = Vault::open(
        &vault.pool,
        ORIGIN,
        &cluster.temp.path().join("vault"),
        &cluster.temp.path().join("key"),
    )
    .await
    .unwrap()
    .with_source_authorization(&network())
    .unwrap();
    let issuers = Arc::get_mut(&mut reopened.grants).unwrap();
    issuers.vertex = Some(offline.clone());
    issuers.device.as_mut().unwrap().1 = offline;
    use_saved_grant(&reopened, id, endpoint, expected, None).await;
    assert!(no_refresh.await.unwrap().is_empty());
    reopened.revoke(id, Purpose::Provider, 1).await.unwrap();
    assert!(vault.read_source(id, endpoint, 1, None).await.is_err());
    id
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn hf_device_intake_keeps_the_requested_profile_separate_from_metered_access() {
    let (cluster, db, mut vault) = fixture().await;
    let marker = WebUpload::HUGGINGFACE;
    let (op, upload) = authorize(&db, HF_ENDPOINT, marker, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let host = "huggingface.co";
    let token = "hf_oauth_fixture-private";
    let (http, peer) = oauth_peer::peer(vec![
        (
            host,
            "POST /oauth/device",
            200,
            json!({
                "verification_uri":"https://huggingface.co/device","user_code":"ABCD",
                "device_code":"fixture-private-device","interval":1,"expires_in":300
            }),
        ),
        (
            host,
            "POST /oauth/token",
            200,
            json!({
                "access_token":token,"token_type":"bearer","expires_in":3600,
                "scope":"openid inference-api profile"
            }),
        ),
        (
            host,
            "GET /oauth/userinfo",
            200,
            json!({
                "sub":"fixture-private-user","preferred_username":"example","isPro":true,
                "email":"fixture-private@example.test"
            }),
        ),
    ])
    .await;
    let issuer = Arc::get_mut(&mut vault.grants)
        .unwrap()
        .device
        .as_mut()
        .unwrap();
    issuer.1 = http;
    issuer.2 = true;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let begin = intake(&worker, op, marker, "", StatusCode::OK).await;
    let challenge = &begin["authorization"];
    let attempt = challenge["attemptId"].as_str().unwrap();
    assert_eq!(challenge["userCode"], "ABCD");
    let wait = intake(&worker, op, marker, attempt, StatusCode::OK).await;
    tokio::time::sleep(Duration::from_secs(
        wait["poll_after_seconds"].as_u64().unwrap(),
    ))
    .await;
    let saved = intake(&worker, op, marker, attempt, StatusCode::OK).await;
    assert_eq!(saved["profile"]["username"], "example");
    assert_eq!(saved["grant_info"]["renewable"], false);
    assert_eq!(saved["grant_info"]["requiresSignIn"], false);
    assert!(saved["grant_info"].get("refreshAfterMs").is_none());
    assert_eq!(saved["profile"]["isPro"], true);
    assert!(saved["profile"].get("email").is_none());
    intake(&worker, op, marker, attempt, StatusCode::UNAUTHORIZED).await;
    let calls = peer.await.unwrap();
    assert_eq!(calls[0].form()["scope"], "openid inference-api profile");
    assert_eq!(calls[1].form()["device_code"], "fixture-private-device");
    assert!(calls[2].headers.contains(&format!("Bearer {token}")));
    drop(worker);
    assert_eq!(
        reopen_and_use(&cluster, &vault, saved, HF_ENDPOINT, token).await,
        id
    );
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn vertex_intake_uses_only_the_approved_document_and_a_short_lived_bearer() {
    let (cluster, db, mut vault) = fixture().await;
    let document = json!({
        "type":"service_account","client_email":"fixture@project-test.iam.gserviceaccount.com",
        "project_id":"project-test","client_id":"123456","private_key_id":"abcd",
        "private_key":include_str!("../../../../../../crates/relay-core/src/providers/chatgpt/connector/oauth/siwc/test-key.pem"),
        "token_uri":"https://oauth2.googleapis.com/token"
    });
    let marker = [WebUpload::VERTEX, document.to_string().as_bytes()].concat();
    let (op, upload) = authorize(&db, VERTEX, &marker, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let token = "fixture-private-vertex";
    let (http, peer) = oauth_peer::peer(vec![(
        "oauth2.googleapis.com",
        "POST /token",
        200,
        json!({"access_token":token,"token_type":"Bearer","expires_in":3600}),
    )])
    .await;
    Arc::get_mut(&mut vault.grants).unwrap().vertex = Some(http);
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    intake(&worker, op, &marker, " ", StatusCode::CONFLICT).await;
    let saved = intake(&worker, op, &marker, "", StatusCode::OK).await;
    assert_eq!(saved["grant_info"]["renewable"], true);
    assert_eq!(saved["grant_info"]["renewalState"], "current");
    assert_eq!(
        saved["grant_info"]["refreshAfterMs"].as_u64().unwrap() + 60_000,
        saved["grant_info"]["expiresAtMs"].as_u64().unwrap()
    );
    intake(&worker, op, &marker, "", StatusCode::CONFLICT).await;
    let calls = peer.await.unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].form()["assertion"].split('.').count(), 3);
    assert!(!String::from_utf8_lossy(&calls[0].body).contains("PRIVATE"));
    drop(worker);
    assert_eq!(
        reopen_and_use(&cluster, &vault, saved, VERTEX, token).await,
        id
    );
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn openrouter_claim_is_one_shot_and_owner_cancellation_wins_during_key_issuance() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let (cluster, db, vault) = fixture().await;
    let marker = WebUpload::OPENROUTER;
    let token = "sk-or-fixture-private";
    let (op, _) = authorize(&db, API_ROOT, marker, None).await;
    let (cancel, _) = authorize(&db, API_ROOT, marker, None).await;
    let steps = (0..2)
        .map(|_| {
            (
                "openrouter.ai".into(),
                "POST /api/v1/auth/keys".into(),
                200,
                "application/json",
                json!({"key":token}).to_string().into_bytes(),
            )
        })
        .collect();
    let owner = db.clone();
    let (http, peer) = oauth_peer::serve_controlled(steps, "", move |index| {
        let owner = owner.clone();
        async move {
            if index == 0 {
                let receipt: Value =
                    sqlx::query_scalar("SELECT relay_hosted.cancel_web_source($1,$2,$3)")
                        .bind(ORIGIN)
                        .bind(SESSION.as_slice())
                        .bind(cancel)
                        .fetch_one(&owner)
                        .await
                        .unwrap();
                assert_eq!(receipt["state"], "cancelled");
            }
        }
    })
    .await;
    let worker = crate::transfers::fixture_openrouter(ORIGIN, vault.clone(), http).await;
    let mut prompts = Vec::new();
    let mut saved = None;
    for (id, expected) in [(cancel, StatusCode::CONFLICT), (op, StatusCode::OK)] {
        let challenge = intake(&worker, id, marker, "", StatusCode::OK).await;
        let auth = &challenge["authorization"];
        prompts.push(auth["authorizationUrl"].as_str().unwrap().to_owned());
        let suffix = format!(
            "{}\nfixture-private-code",
            auth["attemptId"].as_str().unwrap()
        );
        let result = intake(&worker, id, marker, &suffix, expected).await;
        if id == op {
            saved = Some(result);
        }
        intake(&worker, id, marker, &suffix, StatusCode::CONFLICT).await;
    }
    let calls = peer.await.unwrap();
    assert_eq!(calls.len(), 2);
    for (req, url) in calls.iter().zip(prompts) {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let verifier = body["code_verifier"].as_str().unwrap();
        let challenge =
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        assert!(url.contains(&format!("code_challenge={challenge}&")));
        assert_eq!(body["code"], "fixture-private-code");
    }
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT committed_at IS NOT NULL FROM relay_hosted.web_source_intakes WHERE operation_id=$1"
    ).bind(cancel).fetch_one(&db).await.unwrap());
    drop(worker);
    reopen_and_use(&cluster, &vault, saved.unwrap(), API_ROOT, token).await;
}
