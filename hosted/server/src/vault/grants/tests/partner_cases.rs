use super::*;
use serde_json::json;

mod browser;
mod claude;
mod converted;
mod kimi;

const KIMI: &str = "https://api.kimi.ai/coding/v1/chat/completions";
const MARKER: &[u8] = b"Zenith Relay Partner moonshot.kimi_ai_device v1\n";
const VERIFY: &str = "urn:relay:verify:cognition.devin_pkce";
const DEVIN: &[u8] = b"Zenith Relay Partner cognition.devin_pkce v1\n";

fn policy() -> Network {
    serde_json::from_value(json!({"partner_oauth":[
        {"application":{"provider":"kimi_ai","access":"hosted","client_id":"fixture",
            "extra_usage_disabled":true},"pins":{"auth.kimi.ai":"1.1.1.1"}},
        {"application":{"provider":"devin","access":"sign_in",
            "redirect_uri":"http://127.0.0.1:53218/oauth"},"pins":{"api.devin.ai":"1.0.0.1"}}
    ]}))
    .unwrap()
}

fn synthetic(id: Uuid, expires: u64, value: &str) -> String {
    regional(Provider::KimiAi, id, expires, value)
}

fn regional(provider: Provider, id: Uuid, expires: u64, value: &str) -> String {
    use zenith_relay_core::providers::connectors::AccountConnector;
    let app = digest::digest(&digest::SHA256, b"fixture");
    json!({
        "source":id,"provider":provider,"audience":"hosted","application":app.as_ref(),
        "expires":expires,"capacity":provider.issuer_capacity().as_bytes(),"identified":false,
        "credential":format!("relay-grant-v1:{}:{value}",provider.connector_id()),
        "refresh":"synthetic-refresh"
    })
    .to_string()
}

async fn expiring(
    db: &PgPool,
    vault: &Vault,
) -> (Uuid, Zeroizing<Vec<u8>>, Box<partner::StoredGrant>) {
    let (op, upload) = authorize(db, KIMI, MARKER, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let expiry = unix_time_ms() + 15_000;
    let grant = synthetic(id, expiry, "original");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expiry, &grant)
            .await,
        Ok(Some(id))
    );
    let raw = vault.read_source(id, KIMI, 1, None).await.unwrap().provider;
    let Grant::Partner(grant) = Grant::parse(id, KIMI, &raw).unwrap() else {
        panic!()
    };
    (id, raw, grant)
}

fn next_grant(
    id: Uuid,
    ttl: u64,
) -> std::result::Result<partner::StoredGrant, partner::RenewalError> {
    let expires = unix_time_ms() + ttl;
    let raw = synthetic(id, expires, "reissued").replace("synthetic-refresh", "rotated-refresh");
    partner::StoredGrant::read(Provider::KimiAi, &id.to_string(), expires, &raw)
        .ok_or(partner::RenewalError::Unconfirmed)
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn partner_readers_join_one_exchange_and_revocation_fences_a_late_reply() {
    let (_cluster, db, disabled) = fixture().await;
    let reader = || {
        disabled
            .clone()
            .with_source_authorization(&policy())
            .unwrap()
    };
    let vault = reader();
    let other = reader();
    let app = &vault.grants.partners[&Provider::KimiAi].0;
    let (id, raw, grant) = expiring(&db, &vault).await;
    let binding = renewal::Binding::new(id, KIMI, 1, &raw);
    let (began, started) = tokio::sync::oneshot::channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let owner = binding.partner_access(&vault, &grant, app, async move |_| {
        began.send(()).unwrap();
        held.await.unwrap();
        next_grant(id, 600_000)
    });
    let follower = async {
        started.await.unwrap();
        let wait = binding.partner_access(&other, &grant, app, async |_| panic!("second exchange"));
        tokio::pin!(wait);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(150), &mut wait)
                .await
                .is_err()
        );
        release.send(()).unwrap();
        wait.await
    };
    let (first, second) = tokio::join!(owner, follower);
    let first = first.unwrap();
    assert!(first.ends_with(":reissued"));
    assert!(second.is_ok_and(|next| next == first));
    // Automatic exchange replaces the child, not the provider generation.
    let reopened = reader();
    let current = reopened.read_source(id, KIMI, 1, None).await.unwrap();
    assert!(reopened.read_source(id, KIMI, 2, None).await.is_err());
    assert!(
        reopened
            .source_bearer(id, KIMI, 1, &current.provider, false)
            .await
            .is_ok_and(|(token, _)| token == first)
    );
    let frame: Vec<u8> = sqlx::query_scalar(
        "SELECT ciphertext FROM relay_hosted.partner_renewals WHERE connection_id=$1",
    )
    .bind(id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(!frame.windows(15).any(|s| s == b"rotated-refresh"));
    vault.revoke(id, Purpose::Provider, 1).await.unwrap();
    assert!(other.source_bearer(id, KIMI, 1, &raw, false).await.is_err());

    let (id, raw, grant) = expiring(&db, &vault).await;
    let binding = renewal::Binding::new(id, KIMI, 1, &raw);
    let late = binding
        .partner_access(&other, &grant, app, async |_| {
            vault.revoke(id, Purpose::Provider, 1).await.unwrap();
            next_grant(id, 600_000)
        })
        .await;
    assert_eq!(late.err(), Some(Error::Stale));
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM relay_hosted.partner_renewals WHERE connection_id=$1)",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap()
    );
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn unsent_partner_refresh_preserves_the_latest_generation_and_backs_off_across_restarts() {
    let (_cluster, db, disabled) = fixture().await;
    let reader = || {
        disabled
            .clone()
            .with_source_authorization(&policy())
            .unwrap()
    };
    let vault = reader();
    let app = &vault.grants.partners[&Provider::KimiAi].0;
    let (id, raw, grant) = expiring(&db, &vault).await;
    let binding = renewal::Binding::new(id, KIMI, 1, &raw);
    for rotated in [false, true] {
        let failed = binding
            .partner_access(&reader(), &grant, app, async |current| {
                assert_eq!(
                    current.encode().unwrap().contains("rotated-refresh"),
                    rotated
                );
                Err(partner::RenewalError::NotSent)
            })
            .await;
        assert_eq!(failed.err(), Some(Error::ProviderUnavailable));
        let blocked = binding
            .partner_access(&reader(), &grant, app, async |_| {
                panic!("backoff must survive restart")
            })
            .await;
        assert_eq!(blocked.err(), Some(Error::ProviderUnavailable));
        assert_eq!(
            sqlx::query(
                "UPDATE relay_hosted.partner_renewals SET wait_until=clock_timestamp()
             WHERE connection_id=$1 AND lease IS NULL AND wait_until>clock_timestamp()",
            )
            .bind(id)
            .execute(&db)
            .await
            .unwrap()
            .rows_affected(),
            1
        );
        let renewed = binding
            .partner_access(&reader(), &grant, app, async |current| {
                assert_eq!(
                    current.encode().unwrap().contains("rotated-refresh"),
                    rotated
                );
                next_grant(id, if rotated { 600_000 } else { 40_000 })
            })
            .await
            .unwrap();
        assert!(renewed.ends_with(":reissued"));
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn crashed_or_uncommitted_partner_exchange_never_becomes_stealable() {
    let (_cluster, db, disabled) = fixture().await;
    let reader = || {
        disabled
            .clone()
            .with_source_authorization(&policy())
            .unwrap()
    };
    let vault = reader();
    let app = &vault.grants.partners[&Provider::KimiAi].0;
    for abandoned in [true, false] {
        let (id, raw, grant) = expiring(&db, &vault).await;
        let binding = renewal::Binding::new(id, KIMI, 1, &raw);
        if abandoned {
            let (started, held) = tokio::sync::oneshot::channel();
            let cancelled = binding.partner_access(&vault, &grant, app, async move |_| {
                started.send(()).unwrap();
                std::future::pending().await
            });
            tokio::select! {
                _ = cancelled => panic!("lost refresh ownership"),
                received = held => received.unwrap(),
            }
        } else {
            // Simulate a failed write *after* the provider accepted the refresh.
            sqlx::query(
                "ALTER TABLE relay_hosted.partner_renewals ADD CONSTRAINT
                fixture_reject_checkpoint CHECK (ciphertext IS NULL)",
            )
            .execute(&db)
            .await
            .unwrap();
            let failed = binding
                .partner_access(&vault, &grant, app, async |_| next_grant(id, 600_000))
                .await;
            assert_eq!(failed.err(), Some(Error::Database));
        }
        assert_eq!(
            sqlx::query(
                "UPDATE relay_hosted.partner_renewals SET wait_until=clock_timestamp()
             WHERE connection_id=$1 AND lease IS NOT NULL AND ciphertext IS NULL",
            )
            .bind(id)
            .execute(&db)
            .await
            .unwrap()
            .rows_affected(),
            1
        );
        let replay = binding
            .partner_access(&reader(), &grant, app, async |_| {
                panic!("replayed an unconfirmed rotating token")
            })
            .await;
        assert_eq!(replay.err(), Some(Error::RenewalUnconfirmed));
        vault.revoke(id, Purpose::Provider, 1).await.unwrap();
    }
}

#[test]
fn config_rejects_missing_foreign_and_private_pins_and_desktop_permissions() {
    assert!(Network::default().partner_oauth.is_empty());
    assert!(policy().validate_auth().is_ok());
    for pins in [
        json!({}),
        json!({"auth.kimi.com":"1.1.1.1"}),
        json!({"auth.kimi.ai":"127.0.0.1"}),
        json!({"auth.kimi.ai":"1.1.1.1","extra.test":"1.1.1.1"}),
    ] {
        let config: Network = serde_json::from_value(json!({"partner_oauth":[{
            "application":{"provider":"kimi_ai","access":"sign_in","client_id":"fixture"},
            "pins":pins
        }]}))
        .unwrap();
        assert!(config.validate_auth().is_err());
    }
    let mut config = policy();
    config.partner_oauth[0].application.access = Access::Desktop;
    assert!(config.validate_auth().is_err());
    let mut config = policy();
    config.partner_oauth.push(policy().partner_oauth.remove(0));
    assert!(config.validate_auth().is_err());
    let mut config = policy();
    config.partner_oauth[1].application.access = Access::Hosted;
    assert!(config.validate_auth().is_ok());
    config.partner_oauth[1].application =
        serde_json::from_value(json!({"provider":"devin","access":"hosted"})).unwrap();
    assert!(config.validate_auth().is_err());
}

#[test]
fn config_resolves_an_omitted_partner_client_from_the_public_default() {
    let mut config: Network = serde_json::from_value(json!({"partner_oauth":[{
        "application":{"provider":"kimi_ai","access":"sign_in"},
        "pins":{"auth.kimi.ai":"1.1.1.1"}
    }]}))
    .unwrap();
    assert!(config.validate_auth().is_err());
    config.configure_auth().unwrap();
    assert!(config.validate_auth().is_ok());
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn rpc_routes_accept_only_their_enabled_grants_and_never_static_uploads() {
    const ANTIGRAVITY: &[u8] = b"Zenith Relay Partner google.antigravity_pkce v1\n";
    let (_cluster, db, vault) = fixture().await;
    let mut network: Network = serde_json::from_value(json!({
        "auth":{"devin":true,"antigravity":true},
        "partner_oauth":[
            {"application":{"provider":"devin","redirect_uri":"http://127.0.0.1:53218/oauth",
                "extra_usage_disabled":true},"pins":{"api.devin.ai":"1.1.1.1"}},
            {"application":{"provider":"antigravity","redirect_uri":"http://127.0.0.1:53218/oauth",
                "client_id":"fixture","extra_usage_disabled":true},"pins":{
                    "oauth2.googleapis.com":"1.1.1.1","www.googleapis.com":"1.1.1.1",
                    "cloudcode-pa.googleapis.com":"1.1.1.1"}}
        ]
    }))
    .unwrap();
    network.configure_auth().unwrap();
    let enabled = vault.clone().with_source_authorization(&network).unwrap();
    for (provider, marker, wire) in [
        (Provider::Devin, DEVIN, "chat_completions"),
        (Provider::Antigravity, ANTIGRAVITY, "gemini"),
    ] {
        let endpoint = provider.hosted_endpoint().unwrap();
        assert!(!vault.source_grant_enabled(&endpoint));
        assert!(enabled.source_grant_enabled(&endpoint));
        assert!(crate::outbound::valid_text_endpoint(&endpoint));
        assert_eq!(
            crate::outbound::text_wire(&endpoint),
            provider.route().unwrap().upstream[0]
        );
        let actual: String = sqlx::query_scalar("SELECT relay_hosted.text_endpoint_wire($1)")
            .bind(&endpoint)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(actual, wire);
        let (op, upload) = authorize(&db, &endpoint, marker, None).await;
        assert!(vault.grant_target(ORIGIN, op, &upload).await.is_err());
        let target = enabled.grant_target(ORIGIN, op, &upload).await.unwrap();
        assert_eq!(target.endpoint, endpoint);
        let (app_id, issuer, credential, tag) = if provider == Provider::Devin {
            (
                "",
                "cognition.devin_pkce",
                "devin-session-token$fixture",
                1u8,
            )
        } else {
            (
                "fixture",
                "google.antigravity_pkce",
                "fixture-project:fixture-access",
                2u8,
            )
        };
        let expires = unix_time_ms() + 600_000;
        let grant = json!({
            "source":target.source,"provider":provider,"audience":"hosted",
            "application":digest::digest(&digest::SHA256, app_id.as_bytes()).as_ref(),
            "expires":expires,"capacity":vec![tag;32],"identified":true,
            "credential":format!("relay-grant-v1:{issuer}:{credential}")
        })
        .to_string();
        let id = target.source;
        assert_eq!(
            enabled
                .commit_grant(ORIGIN, op, &upload, expires, &grant)
                .await,
            Ok(Some(id))
        );
        let raw = enabled
            .read_source(id, &endpoint, 1, None)
            .await
            .unwrap()
            .provider;
        assert!(
            vault
                .source_bearer(id, &endpoint, 1, &raw, false)
                .await
                .is_err()
        );
        assert!(
            enabled
                .source_bearer(id, &endpoint, 1, &raw, false)
                .await
                .is_ok()
        );
        assert!(
            enabled
                .source_bearer(id, &endpoint, 1, &raw, true)
                .await
                .is_err()
        );
        let (op, upload) = authorize(&db, &endpoint, b"static\n", None).await;
        assert!(
            enabled
                .commit_web_source(ORIGIN, op, &upload)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn verification_consumes_the_permit_without_admitting_any_source() {
    let (_cluster, db, vault) = fixture().await;
    let (op, upload) = authorize(&db, VERIFY, DEVIN, None).await;
    assert!(vault.grant_target(ORIGIN, op, &upload).await.is_err());
    let vault = vault.with_source_authorization(&policy()).unwrap();
    let target = vault.grant_target(ORIGIN, op, &upload).await.unwrap();
    assert_eq!(target.endpoint, VERIFY);
    assert!(!crate::outbound::valid_text_endpoint(VERIFY));
    vault
        .finish_verification(ORIGIN, op, &upload)
        .await
        .unwrap();
    assert!(vault.grant_target(ORIGIN, op, &upload).await.is_err());
    let receipt: serde_json::Value =
        sqlx::query_scalar("SELECT relay_hosted.web_source_receipt($1,$2,$3)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(op)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(receipt, json!({"state":"verified","operation_id":op}));
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM relay_hosted.connection_secret_slots WHERE connection_id=$1)",
    ).bind(target.source).fetch_one(&db).await.unwrap());
    let (op, upload) = authorize(&db, KIMI, DEVIN, None).await;
    assert!(vault.grant_target(ORIGIN, op, &upload).await.is_err());
    let (op, upload) = authorize(&db, KIMI, b"static\n", None).await;
    assert!(vault.commit_web_source(ORIGIN, op, &upload).await.is_err());
    for endpoint in [
        KIMI,
        "https://api.kimi.com/coding/v1/chat/completions",
        "https://api.individual.githubcopilot.com/chat/completions",
    ] {
        assert!(crate::outbound::valid_text_endpoint(endpoint));
        assert_eq!(
            crate::outbound::text_wire(endpoint),
            zenith_relay_core::WireApi::ChatCompletions
        );
        let wire: String = sqlx::query_scalar("SELECT relay_hosted.text_endpoint_wire($1)")
            .bind(endpoint)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(wire, "chat_completions");
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn owner_worker_challenges_are_policy_gated_and_cancellable_without_contacting_an_issuer() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    let (_cluster, db, vault) = fixture().await;
    let (op, _) = authorize(&db, VERIFY, DEVIN, None).await;
    let req = |suffix: &str| {
        Request::post(format!("/api/hosted/v1/transfer/intake/{op}"))
            .header("origin", ORIGIN)
            .header("authorization", format!("Bearer {}", hex::encode([49; 32])))
            .header("content-type", "application/octet-stream")
            .body(Body::from([DEVIN, suffix.as_bytes()].concat()))
            .unwrap()
    };
    let off = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    assert_eq!(
        off.oneshot(req("")).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let vault = vault.with_source_authorization(&policy()).unwrap();
    let worker = crate::transfers::router(ORIGIN, vault).await.unwrap();
    let challenge = worker.clone().oneshot(req("")).await.unwrap();
    assert_eq!(challenge.status(), StatusCode::OK);
    let bytes = to_bytes(challenge.into_body(), 4096).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let auth = &json["data"]["authorization"];
    assert_eq!(auth["flow"], "browser");
    assert!(
        auth["authorizationUrl"]
            .as_str()
            .unwrap()
            .starts_with("https://app.devin.ai/")
    );
    assert!(!json.to_string().contains("code_verifier"));
    let id = auth["attemptId"].as_str().unwrap();
    assert_eq!(id.len(), 43);
    let cancel = format!("{id}\ncancel");
    assert_eq!(
        worker.clone().oneshot(req(&cancel)).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        worker.oneshot(req(&cancel)).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn saved_grant_cannot_open_catalog_or_generation_after_switching_to_sign_in_or_off() {
    let (_cluster, db, disabled) = fixture().await;
    let mut network = policy();
    let reader = |network: &Network| disabled.clone().with_source_authorization(network).unwrap();
    let enabled = reader(&network);
    let (op, upload) = authorize(&db, KIMI, MARKER, None).await;
    let id = enabled
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let expiry = unix_time_ms() + 600_000;
    let grant = synthetic(id, expiry, "unexpired");
    assert_eq!(
        enabled
            .commit_grant(ORIGIN, op, &upload, expiry, &grant)
            .await,
        Ok(Some(id))
    );
    let (binding, outbound) = device_intake::saved_binding(id, KIMI, true);
    let catalog = binding.for_check(&outbound).unwrap();
    let generation = binding.verified(&outbound).unwrap();
    for access in [Access::SignIn, Access::Off, Access::Hosted] {
        network.partner_oauth[0].application.access = access;
        let vault = reader(&network);
        let allowed = access == Access::Hosted;
        assert_eq!(vault.source_grant_enabled(KIMI), allowed);
        assert_eq!(catalog.load(&vault, None).await.is_ok(), allowed);
        assert_eq!(
            generation.load(&vault, Some("model")).await.is_ok(),
            allowed
        );
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn restart_rechecks_operator_policy_and_never_replays_an_uncertain_refresh() {
    let (_cluster, db, disabled) = fixture().await;
    let reader = || {
        disabled
            .clone()
            .with_source_authorization(&policy())
            .unwrap()
    };
    let vault = reader();
    let (op, upload) = authorize(&db, KIMI, MARKER, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let expiry = unix_time_ms() + 30_000;
    let grant = synthetic(id, expiry, "first");
    assert_eq!(
        vault
            .commit_grant(ORIGIN, op, &upload, expiry, &grant)
            .await,
        Ok(Some(id))
    );
    let raw = vault.read_source(id, KIMI, 1, None).await.unwrap().provider;
    assert!(
        disabled
            .source_bearer(id, KIMI, 1, &raw, false)
            .await
            .is_err()
    );
    let binding = renewal::Binding::new(id, KIMI, 1, &raw);
    let Grant::Partner(original) = Grant::parse(id, KIMI, &raw).unwrap() else {
        panic!()
    };
    let app = &vault.grants.partners[&Provider::KimiAi].0;
    let renewed = binding
        .partner_access(&vault, &original, app, async |_| {
            let expiry = unix_time_ms() + 600_000;
            partner::StoredGrant::read(
                Provider::KimiAi,
                &id.to_string(),
                expiry,
                &synthetic(id, expiry, "renewed"),
            )
            .ok_or(partner::RenewalError::Unconfirmed)
        })
        .await
        .unwrap();
    assert!(renewed.ends_with(":renewed"));
    assert!(
        reader()
            .source_bearer(id, KIMI, 1, &raw, false)
            .await
            .is_ok_and(|(token, plan)| plan.is_none() && token == renewed)
    );
    assert!(
        vault
            .source_bearer(id, KIMI, 1, &raw, false)
            .await
            .is_ok_and(|(token, plan)| plan.is_none() && token == renewed)
    );
    vault.revoke(id, Purpose::Provider, 1).await.unwrap();
    assert!(vault.source_bearer(id, KIMI, 1, &raw, false).await.is_err());
    assert!(
        reader()
            .source_bearer(id, KIMI, 1, &raw, false)
            .await
            .is_err()
    );
    let (op, upload) = authorize(&db, KIMI, MARKER, None).await;
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let grant = synthetic(id, expiry, "second");
    vault
        .commit_grant(ORIGIN, op, &upload, expiry, &grant)
        .await
        .unwrap();
    let raw = vault.read_source(id, KIMI, 1, None).await.unwrap().provider;
    let binding = renewal::Binding::new(id, KIMI, 1, &raw);
    let Grant::Partner(original) = Grant::parse(id, KIMI, &raw).unwrap() else {
        panic!()
    };
    let failed = binding
        .partner_access(&vault, &original, app, async |_| {
            Err(partner::RenewalError::Unconfirmed)
        })
        .await;
    assert_eq!(failed.err(), Some(Error::RenewalUnconfirmed));
    let replay = binding
        .partner_access(&reader(), &original, app, async |_| {
            panic!("refresh replayed")
        })
        .await;
    assert_eq!(replay.err(), Some(Error::RenewalUnconfirmed));
    vault.revoke(id, Purpose::Provider, 1).await.unwrap();
    let (id, raw, original) = expiring(&db, &vault).await;
    let binding = renewal::Binding::new(id, KIMI, 1, &raw);
    let rejected = binding
        .partner_access(&vault, &original, app, async |_| {
            Err(partner::RenewalError::Rejected)
        })
        .await;
    assert_eq!(rejected.err(), Some(Error::GrantRejected));
    let replay = binding
        .partner_access(&reader(), &original, app, async |_| {
            panic!("rejected credential used after restart")
        })
        .await;
    assert_eq!(replay.err(), Some(Error::GrantRejected));
}
