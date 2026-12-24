//! Exercise the approval, callback, vault and native sender against local TLS.
use super::*;
use axum::http::StatusCode;
use device_intake::{intake, use_saved_grant};

const MARKER: &[u8] = b"Zenith Relay Partner anthropic.claude_pkce v1\n";
const TOKEN: &str = "platform.claude.com";
const PROFILE: &str = "api.anthropic.com";

fn issuer(vault: Vault, http: reqwest::Client) -> Vault {
    partner_issuer(vault, Provider::Claude, http)
}

fn profile(workspace: &str) -> serde_json::Value {
    json!({
        "organization":{"uuid":workspace,"name":"fixture-private-organization"},
        "account":{"uuid":"fixture-private-user","email":"fixture-private@example.test"}
    })
}

pub(super) async fn converted_source(db: &PgPool, vault: Vault) -> (Vault, Uuid) {
    let (http, login) = oauth_peer::peer(vec![
        (
            TOKEN,
            "POST /v1/oauth/token",
            200,
            json!({"access_token":"fixture-private-token","refresh_token":"fixture-refresh",
                "expires_in":3600}),
        ),
        (PROFILE, "GET /api/oauth/profile", 200, profile("workspace")),
    ])
    .await;
    let vault = issuer(vault, http);
    let endpoint = Provider::Claude.hosted_endpoint().unwrap();
    let (op, _) = authorize(db, &endpoint, MARKER, None).await;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let (reply, _) = browser::callback(&worker, op, MARKER).await;
    let saved = intake(&worker, op, MARKER, &reply, StatusCode::OK).await;
    assert_eq!(login.await.unwrap().len(), 2);
    (
        vault,
        serde_json::from_value(saved["source_id"].clone()).unwrap(),
    )
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn pkce_restart_shared_renewal_catalog_and_messages_preserve_the_same_organization() {
    let (cluster, db, disabled) = fixture().await;
    let endpoint = Provider::Claude.hosted_endpoint().unwrap();
    let (op, upload) = authorize(&db, &endpoint, MARKER, None).await;
    assert!(disabled.grant_target(ORIGIN, op, &upload).await.is_err());
    let (http, login) = oauth_peer::peer(vec![
        (
            TOKEN,
            "POST /v1/oauth/token",
            200,
            json!({
                "access_token":"fixture-private-original","refresh_token":"fixture-private-refresh",
                "expires_in":80
            }),
        ),
        (PROFILE, "GET /api/oauth/profile", 200, profile("workspace")),
    ])
    .await;
    let vault = issuer(disabled.clone(), http);
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let (reply, _) = browser::callback(&worker, op, MARKER).await;
    let saved = intake(&worker, op, MARKER, &reply, StatusCode::OK).await;
    assert_eq!(saved["state"], "saved");
    assert_eq!(saved["source_id"], json!(id));
    assert_eq!(saved["grant_info"]["renewable"], true);
    assert_eq!(saved["grant_info"]["canReauthorize"], true);
    intake(&worker, op, MARKER, &reply, StatusCode::UNAUTHORIZED).await;
    let calls = login.await.unwrap();
    assert!(calls[1].headers.contains("Bearer fixture-private-original"));
    let exchange: serde_json::Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(exchange["code"], "fixture-private-code");
    assert_eq!(exchange["client_id"], "fixture");
    drop(worker);
    drop(vault);

    let restart = async || {
        Vault::open(
            &disabled.pool,
            ORIGIN,
            &cluster.temp.path().join("vault"),
            &cluster.temp.path().join("key"),
        )
        .await
        .unwrap()
    };
    let (http, refresh) = oauth_peer::peer(vec![
        (
            TOKEN,
            "POST /v1/oauth/token",
            200,
            json!({
                "access_token":"fixture-private-rotated","refresh_token":"fixture-private-new",
                "expires_in":3600
            }),
        ),
        (PROFILE, "GET /api/oauth/profile", 200, profile("workspace")),
    ])
    .await;
    let a = issuer(restart().await, http.clone());
    let b = issuer(restart().await, http);
    let read = async |reader: &Vault| {
        let raw = reader
            .read_source(id, &endpoint, 1, None)
            .await
            .unwrap()
            .provider;
        assert!(
            disabled
                .source_bearer(id, &endpoint, 1, &raw, false)
                .await
                .is_err()
        );
        assert!(
            reader
                .source_bearer(id, &endpoint, 1, &raw, false)
                .await
                .is_ok_and(
                    |(access, plan)| plan.is_none() && access.ends_with(":fixture-private-rotated")
                )
        );
    };
    tokio::join!(read(&a), read(&b));
    let calls = refresh.await.unwrap();
    assert_eq!(calls.len(), 2);
    let payload: serde_json::Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(payload["refresh_token"], "fixture-private-refresh");
    assert_eq!(payload["grant_type"], "refresh_token");
    assert!(calls[1].headers.contains("Bearer fixture-private-rotated"));
    let (http, changed) = oauth_peer::peer(vec![
        (
            TOKEN,
            "POST /v1/oauth/token",
            200,
            json!({
                "access_token":"fixture-private-different","expires_in":3600
            }),
        ),
        (
            PROFILE,
            "GET /api/oauth/profile",
            200,
            profile("other-workspace"),
        ),
    ])
    .await;
    let reopened = issuer(restart().await, http);
    let (op, _) = authorize(&db, &endpoint, MARKER, Some(id)).await;
    let worker = crate::transfers::router(ORIGIN, reopened.clone())
        .await
        .unwrap();
    let (reply, _) = browser::callback(&worker, op, MARKER).await;
    intake(&worker, op, MARKER, &reply, StatusCode::CONFLICT).await;
    assert_eq!(changed.await.unwrap().len(), 2);
    read(&reopened).await;
    use_saved_grant(&reopened, id, &endpoint, "fixture-private-rotated", None).await;
    reopened.revoke(id, Purpose::Provider, 1).await.unwrap();
    assert!(a.read_source(id, &endpoint, 1, None).await.is_err());
}
