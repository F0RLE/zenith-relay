use super::*;
use zenith_relay_core::WireApi;

const COM: &[u8] = b"Zenith Relay Partner moonshot.kimi_com_device v1\n";
const DEVICE: &str = "3a36f7e7-f36b-4995-be6e-9906c5d070de";

fn verified_network(pins: serde_json::Value) -> Network {
    serde_json::from_value(json!({
        "auth":{"kimi_code":true},"subscription_extra_usage_disabled":["kimi_code"],
        "partner_oauth":[{"application":{"provider":"kimi_ai","access":"hosted",
            "client_id":"fixture","extra_usage_disabled":true,"verify_account":true},"pins":pins}]
    }))
    .unwrap()
}

#[test]
fn verified_account_requires_the_matching_regional_profile_pin() {
    for pins in [
        json!({"auth.kimi.ai":"1.1.1.1"}),
        json!({"auth.kimi.ai":"1.1.1.1","api.kimi.com":"1.0.0.1"}),
        json!({"auth.kimi.ai":"1.1.1.1","api.kimi.ai":"127.0.0.1"}),
    ] {
        assert!(verified_network(pins).validate_auth().is_err());
    }
    let pins = json!({"auth.kimi.ai":"1.1.1.1","api.kimi.ai":"1.0.0.1"});
    assert!(verified_network(pins).validate_auth().is_ok());
}

async fn scope(db: &PgPool) -> Uuid {
    let scope = Uuid::new_v4();
    let provider = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    sqlx::query("INSERT INTO relay_hosted.identity_providers VALUES ($1,'https://identity.example','fixture',$2)")
        .bind(provider).bind([21u8; 32].as_slice()).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.configuration_revisions
        SELECT $1,2,1,'qualification','verify_customer_access',user_id,$2,ARRAY[gen_random_uuid()],
               now(),now()+interval '1 hour' FROM relay_hosted.admin_sessions WHERE verifier=$3",
    )
    .bind(scope)
    .bind(provider)
    .bind(SESSION.as_slice())
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=$1")
        .bind(scope).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    scope
}

async fn inventory(
    db: &PgPool,
    scope: Uuid,
    source: Uuid,
    revision: i64,
    endpoint: &str,
    model: &str,
) -> Uuid {
    sqlx::query_scalar(
        "WITH stock AS (
            INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,model,source_label,
                max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until,wire_api)
            VALUES (gen_random_uuid(),$1,$2,$3,0,false,$4,$5,'fixture',2048,128,1,0,65,
                now()+interval '30 minutes',relay_hosted.text_endpoint_wire($4)) RETURNING id,scope_id,model
         ) INSERT INTO relay_hosted.text_model_rules(id,scope_id,model)
         SELECT id,scope_id,model FROM stock RETURNING id",
    ).bind(scope).bind(source).bind(revision).bind(endpoint).bind(model).fetch_one(db).await.unwrap()
}

async fn admit<'a>(db: impl sqlx::PgExecutor<'a>, item: Uuid) -> String {
    sqlx::query_scalar("SELECT relay_hosted.change_text_rule($1,$2,$3,gen_random_uuid(),0,'admit','{}',NULL,NULL,NULL,NULL,NULL,NULL)")
        .bind(ORIGIN).bind(SESSION.as_slice()).bind(item).fetch_one(db).await.unwrap()
}

async fn park(db: &PgPool, source: Uuid) {
    let result: String = sqlx::query_scalar(
        "SELECT relay_hosted.change_source_serving($1,$2,$3,gen_random_uuid(),0,'park',false)",
    )
    .bind(ORIGIN)
    .bind(SESSION.as_slice())
    .bind(source)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(result, "applied");
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn capacity_is_exclusive_across_restarts_wires_legacy_grants_and_static_keys() {
    let (cluster, db, disabled) = fixture().await;
    let network = verified_network(json!({"auth.kimi.ai":"1.1.1.1","api.kimi.ai":"1.0.0.1"}));
    let vault = disabled
        .clone()
        .with_source_authorization(&network)
        .unwrap();
    let other = Vault::open(
        &disabled.pool,
        ORIGIN,
        &cluster.temp.path().join("vault"),
        &cluster.temp.path().join("key"),
    )
    .await
    .unwrap()
    .with_source_authorization(&network)
    .unwrap();
    let messages = "https://api.kimi.ai/coding/v1/messages";
    let save = async |v: &Vault, endpoint: &str, owner: Option<u8>, edit: Option<Uuid>| {
        let (op, upload) = authorize(&db, endpoint, MARKER, edit).await;
        let id = v.grant_target(ORIGIN, op, &upload).await.unwrap().source;
        let expiry = unix_time_ms() + 600_000;
        let mut slot: serde_json::Value =
            serde_json::from_str(&synthetic(id, expiry, "fixture")).unwrap();
        if let Some(tag) = owner {
            slot["capacity"] = json!(vec![tag; 32]);
            slot["identified"] = json!(true);
        }
        v.commit_grant(ORIGIN, op, &upload, expiry, &slot.to_string())
            .await
    };
    let plan = async || {
        let kind = SubscriptionKey::KimiCode;
        let frame = subscription_keys::frame(kind, "sk-kimi-fixture");
        let op = subscription_keys::permit(&db, messages, kind, &frame, None).await;
        let upload = WebUpload::new(Zeroizing::new([49; 32]), Bytes::from(frame));
        other.commit_subscription_key(ORIGIN, op, &upload).await
    };
    let conflict = Err(Error::Conflict);
    let first = save(&vault, KIMI, Some(1), None).await.unwrap().unwrap();
    let second = save(&other, messages, Some(2), None)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(save(&other, messages, Some(1), None).await, conflict);
    assert_eq!(save(&vault, KIMI, Some(3), Some(first)).await, conflict);
    assert!(vault.read_source(first, KIMI, 1, None).await.is_ok());
    assert_eq!(
        save(&vault, KIMI, Some(1), Some(first)).await,
        Ok(Some(first))
    );
    let legacy = disabled.with_source_authorization(&policy()).unwrap();
    let old = save(&legacy, KIMI, None, None).await.unwrap().unwrap();
    let key = plan().await.unwrap().unwrap();
    let third = save(&vault, KIMI, Some(3), None).await.unwrap().unwrap();
    assert_ne!(old, key);
    let scope = scope(&db).await;
    let a = inventory(&db, scope, first, 2, KIMI, "model").await;
    let b = inventory(&db, scope, second, 1, messages, "model").await;
    let c = inventory(&db, scope, old, 1, KIMI, "model").await;
    let d = inventory(&db, scope, key, 1, messages, "another-model").await;
    assert_eq!(admit(&db, a).await, "applied");
    assert_eq!(admit(&db, b).await, "applied");
    assert_eq!(admit(&db, c).await, "conflict");
    assert_eq!(admit(&db, d).await, "conflict");
    park(&db, first).await;
    assert_eq!(admit(&db, d).await, "conflict");
    park(&db, second).await;
    // Different model locks cannot serialize this race. Exactly one shared
    // source may enter, and parking it makes the other eligible.
    let mut tx = db.begin().await.unwrap();
    assert_eq!(admit(&mut *tx, c).await, "applied");
    let mut competing = db.acquire().await.unwrap();
    let pending = admit(&mut *competing, d);
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(150), &mut pending)
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    assert_eq!(pending.await, "conflict");
    park(&db, old).await;
    assert_eq!(admit(&db, d).await, "applied");
    let verified = inventory(&db, scope, third, 1, KIMI, "model").await;
    assert_eq!(admit(&db, verified).await, "conflict");
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn regional_kimi_routes_bind_one_wire_without_accepting_a_key_or_a_second_weight() {
    let (_cluster, db, disabled) = fixture().await;
    let network: Network = serde_json::from_value(json!({"partner_oauth":[
        {"application":{"provider":"kimi_ai","access":"hosted","client_id":"fixture",
            "extra_usage_disabled":true},"pins":{"auth.kimi.ai":"1.1.1.1"}},
        {"application":{"provider":"kimi_com","access":"hosted","client_id":"fixture",
            "extra_usage_disabled":true},"pins":{"auth.kimi.com":"1.0.0.1"}}
    ]}))
    .unwrap();
    let vault = disabled
        .clone()
        .with_source_authorization(&network)
        .unwrap();
    for (provider, marker, wrong) in [
        (Provider::KimiAi, MARKER, COM),
        (Provider::KimiCom, COM, MARKER),
    ] {
        let root = provider.route().unwrap().base_url;
        let app = &vault.grants.partners[&provider].0;
        for (wire, suffix) in [
            (WireApi::ChatCompletions, "/chat/completions"),
            (WireApi::Messages, "/messages"),
            (WireApi::Responses, ""),
        ] {
            let endpoint = format!("{root}{suffix}");
            assert_eq!(
                provider.hosted_endpoint_for(wire).as_deref(),
                Some(endpoint.as_str())
            );
            assert!(crate::outbound::partner_allows(app, &endpoint));
            assert!(crate::outbound::valid_text_endpoint(&endpoint));
            assert_eq!(crate::outbound::text_wire(&endpoint), wire);
            let sql_wire: String = sqlx::query_scalar("SELECT relay_hosted.text_endpoint_wire($1)")
                .bind(&endpoint)
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(sql_wire, wire.as_str());
            let addresses: Vec<String> =
                sqlx::query_scalar("SELECT relay_hosted.generation_addresses($1)")
                    .bind(&endpoint)
                    .fetch_all(&db)
                    .await
                    .unwrap();
            assert_eq!(addresses, [endpoint.as_str()]);
            let (op, upload) = authorize(&db, &endpoint, marker, None).await;
            assert!(disabled.grant_target(ORIGIN, op, &upload).await.is_err());
            assert!(
                vault
                    .partner_issuer(
                        &endpoint,
                        &WebUpload::new(Zeroizing::new([49; 32]), Bytes::from_static(wrong))
                    )
                    .is_none()
            );
            let id = vault
                .grant_target(ORIGIN, op, &upload)
                .await
                .unwrap()
                .source;
            let expires = unix_time_ms() + 600_000;
            let payload = |source| {
                regional(provider, source, expires, "regional")
                    .replace("_device:", &format!("_device@{DEVICE}:"))
            };
            assert_eq!(
                vault
                    .commit_grant(ORIGIN, op, &upload, expires, &payload(id))
                    .await,
                Ok(Some(id))
            );
            let raw = vault
                .read_source(id, &endpoint, 1, None)
                .await
                .unwrap()
                .provider;
            assert!(
                vault
                    .source_bearer(id, &endpoint, 1, &raw, false)
                    .await
                    .is_ok()
            );
            assert!(
                vault
                    .source_bearer(id, &endpoint, 1, b"static", false)
                    .await
                    .is_err()
            );
            let device = DEVICE.replace('-', "");
            device_intake::use_saved_grant(&vault, id, &endpoint, "regional", Some(&device)).await;
            let alternate = provider
                .hosted_endpoint_for(if wire == WireApi::Messages {
                    WireApi::Responses
                } else {
                    WireApi::Messages
                })
                .unwrap();
            assert!(vault.read_source(id, &alternate, 1, None).await.is_err());
            let (op, upload) = authorize(&db, &alternate, marker, None).await;
            let other = vault
                .grant_target(ORIGIN, op, &upload)
                .await
                .unwrap()
                .source;
            assert_eq!(
                vault
                    .commit_grant(ORIGIN, op, &upload, expires, &payload(other))
                    .await,
                Ok(Some(other))
            );
            assert_ne!(id, other);
            vault.revoke(other, Purpose::Provider, 1).await.unwrap();
            let (op, upload) = authorize(&db, &endpoint, b"static\n", None).await;
            assert!(vault.commit_web_source(ORIGIN, op, &upload).await.is_err());
            vault.revoke(id, Purpose::Provider, 1).await.unwrap();
        }
    }
}
