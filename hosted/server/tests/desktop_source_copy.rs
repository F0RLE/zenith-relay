#[path = "support/source_copy_browser.rs"]
mod browser;
#[allow(dead_code)]
mod support;

use reqwest::{Client, RequestBuilder, Response};
use ring::{digest, hmac};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{fs, time::Duration};
use support::Cluster;
use uuid::Uuid;
use zenith_relay_hosted::{
    config::Config,
    db, transfers,
    vault::{Purpose, Vault},
};
use zenith_relay_hosted_device::{
    COPY_COMMIT_PATH, COPY_STATUS_PATH, CopyKey, CopyPlan, CopyProxy, CopyReview, Destination,
    DeviceKey,
};

const ORIGIN: &str = "https://relay.example";
const PROVIDER: &str = "fixture-provider-copy-key";
const PROXY: &str = "http://fixture-proxy:fixture-password@127.0.0.1:9080/";
const ENDPOINT: &str = "http://127.0.0.1:9081/v1";
const SESSION: [u8; 32] = [24; 32];

async fn review(
    runtime: &PgPool,
    r: CopyReview,
    approver: &[u8],
    device_revision: Option<i64>,
    passkey_revision: Option<i64>,
) -> Value {
    let p = &r.plan;
    // Browser tests verify the real assertion. These values exercise the
    // guarded database transaction with a synthetic zero-counter passkey.
    const CREDENTIAL: [u8; 32] = [18; 32];
    sqlx::query_scalar(
        "SELECT relay_hosted.review_source_copy($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
        0,false,false,floor(extract(epoch FROM clock_timestamp())*1000)::bigint+30000)",
    )
    .bind(ORIGIN)
    .bind(approver)
    .bind(p.installation_id)
    .bind(p.device_id)
    .bind(p.operation_id)
    .bind(p.source_id)
    .bind(sqlx::types::Json(p))
    .bind(r.verifier_bytes().unwrap().as_slice())
    .bind(r.commitment_bytes().unwrap().as_slice())
    .bind(device_revision)
    .bind(passkey_revision.map(|_| CREDENTIAL.as_slice()))
    .bind(passkey_revision)
    .fetch_one(runtime)
    .await
    .unwrap()
}

async fn worker(vault: &Vault) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}", listener.local_addr().unwrap());
    let app = transfers::configured_router(ORIGIN, vault.clone(), Some([1, 1, 1, 1].into()))
        .await
        .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (local, task)
}

fn proof(key: &CopyKey) -> zeroize::Zeroizing<String> {
    let record = key.protected_record();
    zeroize::Zeroizing::new(record.split_once('\n').unwrap().1.to_owned())
}

async fn state(response: Response) -> Value {
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let reply = response.json::<Value>().await.unwrap();
    assert!(!reply.to_string().contains("fixture-password"));
    assert!(!reply.to_string().contains(PROVIDER));
    reply["data"]["state"].clone()
}

// Migration 0136 preserves this mode only for installations already claimed.
// A freshly paired device must not change a new installation's strict policy.
async fn previously_claimed_installation(admin: &PgPool, iid: Uuid) {
    let updated = sqlx::query(
        "UPDATE relay_hosted.desktop_auth_policy p SET strict=false
         FROM relay_hosted.installations i WHERE p.installation_id=i.id AND i.id=$1
           AND i.setup_state='claimed' AND p.strict",
    )
    .bind(iid)
    .execute(admin)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
}

async fn copy_denied(request: RequestBuilder) {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), 401);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let reply: Value = response.json().await.unwrap();
    assert_eq!(reply["error"]["code"], "copy_not_authorized");
    assert!(reply.get("data").is_none());
}

async fn expire_waiting_copy(db: &PgPool, op: Uuid, submit: RequestBuilder) -> Response {
    let mut vault_lock = db.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM (SELECT pg_advisory_xact_lock(98653249,1)) locked",
    )
    .fetch_one(&mut *vault_lock)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE relay_hosted.desktop_source_copies SET
        approved_at=statement_timestamp()-interval '594 seconds',
        expires_at=statement_timestamp()+interval '6 seconds' WHERE operation_id=$1",
    )
    .bind(op)
    .execute(db)
    .await
    .unwrap();
    let (response, ()) = tokio::join!(submit.send(), async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(blocker)
                .fetch_one(db)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("transfer reached the vault lock before expiry");
        sqlx::query(
            "SELECT pg_sleep(greatest(extract(epoch FROM expires_at-clock_timestamp()),0)::float8)
            FROM relay_hosted.desktop_source_copies WHERE operation_id=$1",
        )
        .bind(op)
        .execute(db)
        .await
        .unwrap();
        vault_lock.rollback().await.unwrap();
    });
    response.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an isolated PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn copy_is_fenced_atomic_and_never_uses_the_read_grant_to_write() {
    let c = Cluster::new();
    let bootstrap = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    c.create_logins(&bootstrap, &["fixture_runtime", "fixture_vault"])
        .await;
    let conf = include_str!("../config.example.toml")
        .replace("http://localhost:1443", ORIGIN)
        .replace("\"localhost\"", "\"relay.example\"");
    let mut config = Config::parse(&conf).unwrap();
    // The expiry case holds the vault lock across the shortened grant deadline.
    config.database.lock_timeout_ms = 8_000;
    config.database.statement_timeout_ms = 10_000;
    db::migrate(&bootstrap, ORIGIN).await.unwrap();
    sqlx::raw_sql("GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
        GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations TO fixture_runtime;")
        .execute(&bootstrap).await.unwrap();
    for (sql, var, role) in [
        (
            include_str!("../runtime-grants.sql"),
            ":\"runtime_role\"",
            "fixture_runtime",
        ),
        (
            include_str!("../vault-grants.sql"),
            ":\"vault_role\"",
            "fixture_vault",
        ),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.replace(var, role)))
            .execute(&bootstrap)
            .await
            .unwrap();
    }
    let runtime = db::connect(&config, &c.dsn("fixture_runtime"))
        .await
        .unwrap();
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    let vault_pool = db::connect(&config, &c.dsn("fixture_vault")).await.unwrap();
    let dir = c.temp.path().join("copy-vault");
    fs::create_dir(&dir).unwrap();
    let key_file = c.temp.path().join("copy-vault-key");
    fs::write(&key_file, [31; 32]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let vault = Vault::open(&vault_pool, ORIGIN, &dir, &key_file)
        .await
        .unwrap();
    assert!(
        transfers::router("http://localhost:1443", vault.clone())
            .await
            .is_err()
    );
    assert!(
        Vault::open(&runtime, ORIGIN, &dir, &key_file)
            .await
            .is_err()
    );

    let iid = sqlx::query_scalar::<_, Uuid>("SELECT id FROM relay_hosted.installations")
        .fetch_one(&bootstrap)
        .await
        .unwrap();
    let owner = Uuid::new_v4();
    let device = Uuid::new_v4();
    let credential = [18u8; 32];
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.bind_first_owner($1,1,$2,$3,$4,'{\"cred\":{\"counter\":0}}',9223372036854775807)"
        )
        .bind(iid)
        .bind(ORIGIN)
        .bind(owner)
        .bind(credential.as_slice())
        .fetch_one(&bootstrap)
        .await
        .unwrap()
    );
    sqlx::query("INSERT INTO relay_hosted.admin_sessions
        SELECT $1,$2,$3,authorization_epoch,1,now()-interval '3 minutes',now(),now()+interval '8 hours'
        FROM relay_hosted.installations WHERE id=$4")
        .bind(SESSION.as_slice()).bind(owner).bind(credential.as_slice()).bind(iid)
        .execute(&bootstrap).await.unwrap();
    check_intake_expiry(&bootstrap, &runtime, iid, owner).await;
    let dest = Destination::parse(&format!(
        "{ORIGIN}/admin/connections#relay-device={iid}.{device}"
    ))
    .unwrap();
    let paired = DeviceKey::generate(dest.clone()).unwrap();
    sqlx::query("INSERT INTO relay_hosted.management_devices (id,installation_id,owner_id,installation_epoch,
        owner_epoch,label,scope,revision,invited_at,approve_by,approved_at,expires_at,verifier)
        SELECT $1,id,$2,authorization_epoch,1,'Test desktop','connections.read',2,
            now(),now()+interval '5 minutes',now(),now()+interval '24 hours',$3
        FROM relay_hosted.installations WHERE id=$4")
        .bind(device).bind(owner).bind(paired.verifier().as_slice()).bind(iid).execute(&bootstrap).await.unwrap();
    let new_key = |proxy: Option<&str>, source_id| {
        CopyKey::create(
            &dest,
            CopyPlan {
                origin: ORIGIN.to_owned(),
                installation_id: iid,
                device_id: device,
                operation_id: Uuid::new_v4(),
                source_id,
                label: "Synthetic local source".into(),
                endpoint: ENDPOINT.into(),
                proxy: proxy.and_then(CopyProxy::from_route),
            },
            PROVIDER,
            proxy,
        )
        .unwrap()
    };
    let source = Uuid::new_v4();
    let key = new_key(Some(PROXY), source);
    let preview = |key: &CopyKey| review(&runtime, key.review().clone(), &SESSION, None, None);
    let receipt = |key: &CopyKey| review(&runtime, key.review().clone(), &SESSION, Some(2), None);
    let confirm = |key: &CopyKey, revision| {
        review(
            &runtime,
            key.review().clone(),
            &SESSION,
            Some(2),
            Some(revision),
        )
    };
    let auth = proof(&key);
    let persisted = key.protected_record();
    let (local, task) = worker(&vault).await;
    let http = Client::builder().no_proxy().build().unwrap();
    let status = || {
        http.get(format!("{local}{COPY_STATUS_PATH}"))
            .bearer_auth(auth.as_str())
    };
    let submit = |value: String| {
        http.post(format!("{local}{COPY_COMMIT_PATH}"))
            .bearer_auth(auth.as_str())
            .header("content-type", "application/octet-stream")
            .body(value)
    };
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM relay_hosted.connection_secret_slots WHERE connection_id=$1",
        )
        .bind(source)
        .fetch_one(&bootstrap)
    };
    let body = format!("{PROVIDER}\n{PROXY}");
    copy_denied(status()).await;
    copy_denied(submit(body.clone())).await;
    assert_eq!(count().await.unwrap(), 0);
    previously_claimed_installation(&bootstrap, iid).await;
    assert_eq!(
        state(status().send().await.unwrap()).await,
        "awaiting_approval"
    );
    copy_denied(submit(body.clone())).await;
    assert_eq!(
        review(
            &runtime,
            key.review().clone(),
            &paired.verifier(),
            Some(2),
            Some(1)
        )
        .await["state"],
        "denied"
    );
    assert_eq!(preview(&key).await["state"], "awaiting_approval");
    assert_eq!(receipt(&key).await["state"], "fresh_required");
    assert_eq!(count().await.unwrap(), 0);
    sqlx::query("UPDATE relay_hosted.admin_sessions SET created_at=now()")
        .execute(&bootstrap)
        .await
        .unwrap();
    assert_eq!(receipt(&key).await["state"], "fresh_required");
    assert_eq!(confirm(&key, 1).await["state"], "applied");
    let deadline = || {
        sqlx::query_scalar::<_, i64>("SELECT floor(extract(epoch from expires_at)*1000)::bigint
            FROM relay_hosted.desktop_source_copies c JOIN relay_hosted.admin_credentials k
            ON k.passkey_id=c.confirmed_by_passkey_id WHERE c.operation_id=$1 AND c.device_revision=2 AND k.credential_id=$2")
            .bind(key.review().plan.operation_id)
            .bind(credential.as_slice())
            .fetch_one(&bootstrap)
    };
    let approved_until = deadline().await.unwrap();
    assert_eq!(receipt(&key).await["state"], "applied");
    assert_eq!(deadline().await.unwrap(), approved_until);
    for changed in [
        CopyReview {
            commitment: "00".repeat(32),
            ..key.review().clone()
        },
        CopyReview {
            verifier: "00".repeat(32),
            ..key.review().clone()
        },
        CopyReview {
            plan: CopyPlan {
                label: "Changed plan".into(),
                ..key.review().plan.clone()
            },
            ..key.review().clone()
        },
    ] {
        assert_eq!(
            review(&runtime, changed, &SESSION, Some(2), None).await["state"],
            "conflict"
        );
    }
    assert_eq!(
        receipt(&new_key(Some(PROXY), source)).await["state"],
        "conflict"
    );
    assert_eq!(state(status().send().await.unwrap()).await, "approved");
    let pairing = paired.protected_record();
    let read_bearer = format!(
        "rhd1.{iid}.{device}.{}",
        pairing.split_once('\n').unwrap().1
    );
    for r in [
        submit(body.clone()).header("origin", ORIGIN),
        submit(body.clone()).header("cookie", "fixture=1"),
        http.post(format!("{local}{COPY_COMMIT_PATH}"))
            .bearer_auth(&read_bearer)
            .header("content-type", "application/octet-stream")
            .body(body.clone()),
        http.get(format!("{local}{COPY_STATUS_PATH}"))
            .bearer_auth(key.review().code()),
        http.get(format!("{local}{COPY_STATUS_PATH}"))
            .bearer_auth(auth.replace(&iid.to_string(), &Uuid::new_v4().to_string())),
    ] {
        assert_eq!(r.send().await.unwrap().status(), 401);
    }
    assert_eq!(
        state(submit(format!("{PROVIDER}\n")).send().await.unwrap()).await,
        "conflict"
    );
    assert_eq!(
        state(
            submit(format!("changed-key\n{PROXY}"))
                .send()
                .await
                .unwrap()
        )
        .await,
        "conflict"
    );
    assert_eq!(
        state(
            submit(body.replace("fixture-password", "changed-proxy"))
                .send()
                .await
                .unwrap()
        )
        .await,
        "conflict"
    );
    assert_eq!(count().await.unwrap(), 0);

    sqlx::raw_sql("CREATE FUNCTION relay_hosted.reject_copy_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'fixture aborted'; END $$;
        CREATE CONSTRAINT TRIGGER reject_copy_fixture AFTER UPDATE ON relay_hosted.desktop_source_copies
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_copy_fixture();")
        .execute(&bootstrap).await.unwrap();
    assert_eq!(submit(body.clone()).send().await.unwrap().status(), 503);
    assert_eq!(state(status().send().await.unwrap()).await, "approved");
    assert_eq!(count().await.unwrap(), 0);
    assert_eq!(vault.collect_unreferenced().await.unwrap(), 2);
    sqlx::raw_sql(
        "DROP TRIGGER reject_copy_fixture ON relay_hosted.desktop_source_copies;
        DROP FUNCTION relay_hosted.reject_copy_fixture();",
    )
    .execute(&bootstrap)
    .await
    .unwrap();

    // Discard the first reply and restart the worker. The persisted native operation reconciles without the keys.
    drop(submit(body.clone()).send().await.unwrap());
    task.abort();
    let reopened = Vault::open(&vault_pool, ORIGIN, &dir, &key_file)
        .await
        .unwrap();
    let (local, task) = worker(&reopened).await;
    let saved = CopyKey::restore(&persisted).unwrap();
    assert_eq!(
        state(
            http.get(format!("{local}{COPY_STATUS_PATH}"))
                .bearer_auth(proof(&saved).as_str())
                .send()
                .await
                .unwrap()
        )
        .await,
        "committed"
    );
    assert_eq!(
        state(
            http.post(format!("{local}{COPY_COMMIT_PATH}"))
                .bearer_auth(proof(&saved).as_str())
                .header("content-type", "application/octet-stream")
                .body("replacement\n")
                .send()
                .await
                .unwrap()
        )
        .await,
        "committed"
    );
    assert_eq!(count().await.unwrap(), 2);
    assert_eq!(
        &*vault.read(source, Purpose::Provider, 1).await.unwrap(),
        PROVIDER.as_bytes()
    );
    assert_eq!(
        &*vault.read(source, Purpose::Proxy, 1).await.unwrap(),
        PROXY.as_bytes()
    );
    let inventory: Value =
        sqlx::query_scalar("SELECT relay_hosted.device_connections($1,$2,$3,$4,NULL)")
            .bind(ORIGIN)
            .bind(iid)
            .bind(device)
            .bind(paired.verifier().as_slice())
            .fetch_one(&runtime)
            .await
            .unwrap();
    assert_eq!(inventory["items"][0]["label"], "Synthetic local source");
    assert_eq!(inventory["items"][0]["proxy_bound"], true);
    assert_eq!(inventory["items"][0]["verified_models"], json!([]));
    assert!(!inventory.to_string().contains(PROVIDER));
    assert!(!inventory.to_string().contains("fixture-password"));
    let matches = |endpoint, proxy| {
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.source_copy_route($1,$2,$3,$4)")
            .bind(iid)
            .bind(source)
            .bind(endpoint)
            .bind(proxy)
            .fetch_one(&vault_pool)
    };
    assert!(matches(ENDPOINT, true).await.unwrap());
    assert!(!matches(ENDPOINT, false).await.unwrap());
    assert!(!matches("http://127.0.0.1:9082/v1", true).await.unwrap());
    assert_eq!(
        receipt(&new_key(Some(PROXY), source)).await["state"],
        "conflict"
    );

    let direct = new_key(None, Uuid::new_v4());
    assert_eq!(confirm(&direct, 2).await["state"], "applied");
    let apply = |k: &CopyKey| {
        http.post(format!("{local}{COPY_COMMIT_PATH}"))
            .bearer_auth(proof(k).as_str())
            .header("content-type", "application/octet-stream")
            .body(format!("{PROVIDER}\n"))
    };
    let (first, duplicate) = tokio::join!(apply(&direct).send(), apply(&direct).send());
    for reply in [first, duplicate] {
        assert_eq!(state(reply.unwrap()).await, "committed");
    }
    assert!(
        reopened
            .read(direct.review().plan.source_id, Purpose::Provider, 1)
            .await
            .is_ok_and(|value| *value == PROVIDER.as_bytes())
    );
    assert!(
        vault
            .read(direct.review().plan.source_id, Purpose::Proxy, 1)
            .await
            .is_err()
    );
    check_proxy_inventory(&bootstrap, iid, owner, source).await;
    check_web_uploads(&runtime, &reopened, &http, &local).await;

    let expired = new_key(None, Uuid::new_v4());
    assert_eq!(confirm(&expired, 3).await["state"], "applied");
    assert_eq!(
        state(
            expire_waiting_copy(
                &bootstrap,
                expired.review().plan.operation_id,
                apply(&expired)
            )
            .await
        )
        .await,
        "expired"
    );
    assert!(
        vault
            .read(expired.review().plan.source_id, Purpose::Provider, 1)
            .await
            .is_err()
    );
    assert_eq!(vault.collect_unreferenced().await.unwrap(), 0);

    check_shared_proxy_bindings(&bootstrap, &runtime, &reopened, &dest, &local).await;

    let legacy = new_key(None, Uuid::new_v4());
    let info = legacy.review();
    sqlx::query("INSERT INTO relay_hosted.desktop_source_copies
        (installation_id,device_id,operation_id,source_id,plan,verifier,commitment,approved_at,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,now(),now()+interval '10 minutes')")
        .bind(iid).bind(device).bind(info.plan.operation_id).bind(info.plan.source_id)
        .bind(sqlx::types::Json(&info.plan))
        .bind(info.verifier_bytes().unwrap().as_slice()).bind(info.commitment_bytes().unwrap().as_slice())
        .execute(&bootstrap).await.unwrap();
    assert_eq!(preview(&legacy).await["state"], "expired");
    assert_eq!(state(apply(&legacy).send().await.unwrap()).await, "expired");
    let revoked = new_key(None, Uuid::new_v4());
    assert_eq!(
        confirm(&revoked, passkey_revision(&bootstrap).await).await["state"],
        "applied"
    );
    // Neither a retained receipt nor a still-valid approval bypasses a policy change.
    sqlx::query("UPDATE relay_hosted.desktop_auth_policy SET strict=true WHERE installation_id=$1")
        .bind(iid)
        .execute(&bootstrap)
        .await
        .unwrap();
    copy_denied(
        http.get(format!("{local}{COPY_STATUS_PATH}"))
            .bearer_auth(auth.as_str()),
    )
    .await;
    copy_denied(apply(&revoked)).await;
    assert_eq!(preview(&revoked).await["state"], "approved");
    previously_claimed_installation(&bootstrap, iid).await;
    sqlx::query(
        "UPDATE relay_hosted.management_devices SET revoked_at=now(),revision=3 WHERE id=$1",
    )
    .bind(device)
    .execute(&bootstrap)
    .await
    .unwrap();
    assert_eq!(
        state(apply(&revoked).send().await.unwrap()).await,
        "expired"
    );
    assert_eq!(receipt(&revoked).await["state"], "applied");
    assert_eq!(preview(&revoked).await["state"], "expired");
    assert_eq!(
        confirm(&new_key(None, Uuid::new_v4()), 5).await["state"],
        "conflict"
    );
    assert_eq!(
        state(
            http.get(format!("{local}{COPY_STATUS_PATH}"))
                .bearer_auth(auth.as_str())
                .send()
                .await
                .unwrap()
        )
        .await,
        "committed"
    );
    task.abort();
}

async fn check_web_uploads(runtime: &PgPool, vault: &Vault, http: &Client, worker: &str) {
    let sign = |verifier: &[u8; 32], body: &str| {
        let digest = digest::digest(&digest::SHA256, verifier);
        let key = hmac::Key::new(hmac::HMAC_SHA256, verifier);
        (digest, hmac::sign(&key, body.as_bytes()))
    };
    let post = async |path: &str, op: Uuid, verifier: &[u8; 32], body: &str| {
        let response = http
            .post(format!("{worker}/api/hosted/v1/transfer/{path}/{op}"))
            .header("origin", ORIGIN)
            .header("content-type", "application/octet-stream")
            .bearer_auth(hex::encode(verifier))
            .body(body.to_owned())
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        let status = response.status().as_u16();
        let reply: Value = response.json().await.unwrap();
        let text = reply.to_string();
        assert!(!text.contains(PROVIDER) && !text.contains("fixture-password"));
        (status, reply)
    };
    let inventory = || {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.owner_proxies($1,$2)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .fetch_one(runtime)
    };

    // The challenge is generated locally; never send an exchange to an issuer.
    let marker = "Zenith Relay OpenRouter PKCE v1\n";
    for (url, allowed) in [
        ("https://openrouter.ai/api/v1", true),
        ("https://other.example.test/v1", false),
    ] {
        let id = Uuid::new_v4();
        let verifier = [43; 32];
        let (digest, mac) = sign(&verifier, marker);
        let approved: String = sqlx::query_scalar(
            "SELECT relay_hosted.approve_web_source($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(ORIGIN)
        .bind(SESSION.as_slice())
        .bind(id)
        .bind("Synthetic PKCE")
        .bind(url)
        .bind(vec!["fixture-model"])
        .bind(false)
        .bind(digest.as_ref())
        .bind(mac.as_ref())
        .fetch_one(runtime)
        .await
        .unwrap();
        assert_eq!(approved, "approved");
        assert_eq!(post("intake", id, &[44; 32], marker).await.0, 401);
        let (status, response) = post("intake", id, &verifier, marker).await;
        assert_eq!(status, if allowed { 200 } else { 401 });
        if allowed {
            let prompt = &response["data"]["authorization"];
            assert!(
                prompt["authorizationUrl"]
                    .as_str()
                    .unwrap()
                    .starts_with("https://openrouter.ai/auth?code_challenge=")
            );
            assert!(prompt["expiresInSeconds"].as_u64().unwrap() <= 120);
            assert!(!response.to_string().contains("verifier"));
        }
        sqlx::query("SELECT relay_hosted.cancel_web_source($1,$2,$3)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(id)
            .execute(runtime)
            .await
            .unwrap();
        assert_eq!(post("intake", id, &verifier, marker).await.0, 401);
    }

    let proxy_op = Uuid::new_v4();
    let proxy_verifier = [41; 32];
    let (digest, mac) = sign(&proxy_verifier, PROXY);
    let approved: String =
        sqlx::query_scalar("SELECT relay_hosted.approve_owner_proxy_import($1,$2,$3,$4,$5)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(proxy_op)
            .bind(digest.as_ref())
            .bind(mac.as_ref())
            .fetch_one(runtime)
            .await
            .unwrap();
    assert_eq!(approved, "approved");
    // A trailing newline changes the approved bytes, not the parsed proxy.
    let (status, reply) = post("proxies", proxy_op, &proxy_verifier, &format!("{PROXY}\n")).await;
    assert_eq!(status, 401);
    assert_eq!(reply["error"]["code"], "proxy_import_not_authorized");
    assert_eq!(inventory().await.unwrap()["items"], json!([]));
    let (status, reply) = post("proxies", proxy_op, &proxy_verifier, PROXY).await;
    assert_eq!(status, 200);
    assert_eq!(reply["data"], json!({"added": 1, "duplicates": 0}));
    assert_eq!(
        post("proxies", proxy_op, &proxy_verifier, PROXY).await.0,
        401
    );
    let row = inventory().await.unwrap()["items"][0].clone();
    assert_eq!(row["endpoint"], "http://127.0.0.1:9080");
    let proxy: Uuid = serde_json::from_value(row["id"].clone()).unwrap();

    let source_op = Uuid::new_v4();
    let source_verifier = [42; 32];
    let body = format!("{PROVIDER}\nsaved:{proxy}");
    let (digest, mac) = sign(&source_verifier, &body);
    let approved: String =
        sqlx::query_scalar("SELECT relay_hosted.approve_web_source($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(source_op)
            .bind("Synthetic web source")
            .bind(ENDPOINT)
            .bind(vec!["fixture-model"])
            .bind(true)
            .bind(digest.as_ref())
            .bind(mac.as_ref())
            .fetch_one(runtime)
            .await
            .unwrap();
    assert_eq!(approved, "approved");
    let (status, reply) = post(
        "intake",
        source_op,
        &source_verifier,
        &format!("other-{body}"),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(reply["error"]["code"], "source_intake_conflict");
    let (status, reply) = post("intake", source_op, &source_verifier, &body).await;
    assert_eq!(status, 200);
    assert_eq!(reply["data"]["state"], "saved");
    let source: Uuid = serde_json::from_value(reply["data"]["source_id"].clone()).unwrap();
    assert_eq!(
        post("intake", source_op, &source_verifier, &body).await.0,
        401
    );
    assert_eq!(inventory().await.unwrap()["items"][0]["source_count"], 1);
    for (purpose, expected) in [(Purpose::Provider, PROVIDER), (Purpose::Proxy, PROXY)] {
        assert_eq!(
            &*vault.read(source, purpose, 1).await.unwrap(),
            expected.as_bytes()
        );
    }

    let configuration = async |tag: &[u8]| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_source_configuration($1,$2,$3)",
        )
        .bind(ORIGIN)
        .bind(tag)
        .bind(source)
        .fetch_one(runtime)
        .await
        .unwrap()
    };
    assert_eq!(configuration(&[0; 32]).await, None);
    assert_eq!(
        configuration(&SESSION).await.unwrap(),
        json!({"source_id":source,"revision":"0","label":"Synthetic web source","endpoint":ENDPOINT,
            "proxied":true,"proxy_id":proxy,"route_editable":true})
    );
    let edit = async |op, body: &str, name: &str, url: &str, revision: i64, route: &str| {
        let (digest, mac) = sign(&source_verifier, body);
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.approve_web_source_edit($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(ORIGIN)
        .bind(SESSION.as_slice())
        .bind(op)
        .bind(name)
        .bind(url)
        .bind(digest.as_ref())
        .bind(mac.as_ref())
        .bind(source)
        .bind(revision)
        .bind(route)
        .fetch_one(runtime)
        .await
        .unwrap()
    };
    let receipt = async |op| {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.web_source_receipt($1,$2,$3)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(op)
            .fetch_one(runtime)
            .await
            .unwrap()
    };
    let rename = Uuid::new_v4();
    let stale = Uuid::new_v4();
    assert_eq!(
        edit(rename, "\n", "Renamed", ENDPOINT, 0, "keep").await,
        "approved"
    );
    assert_eq!(
        edit(stale, "\n", "Stale", ENDPOINT, 0, "keep").await,
        "approved"
    );
    assert_eq!(post("intake", rename, &source_verifier, "\n").await.0, 200);
    assert_eq!(
        receipt(rename).await,
        json!({"state":"saved","operation_id":rename,"source_id":source})
    );
    assert_eq!(post("intake", stale, &source_verifier, "\n").await.0, 409);
    assert_eq!(
        edit(Uuid::new_v4(), "\n", "Stale", ENDPOINT, 0, "keep").await,
        "conflict"
    );
    assert_eq!(
        configuration(&SESSION).await.unwrap(),
        json!({"source_id":source,"revision":"1","label":"Renamed","endpoint":ENDPOINT,
            "proxied":true,"proxy_id":proxy,"route_editable":true})
    );
    assert_eq!(
        &*vault.read(source, Purpose::Provider, 1).await.unwrap(),
        PROVIDER.as_bytes()
    );
    assert_eq!(inventory().await.unwrap()["items"][0]["source_count"], 1);

    let new_endpoint = "http://127.0.0.1:9082/v1";
    let no_key = Uuid::new_v4();
    assert_eq!(
        edit(no_key, "\n", "Renamed", new_endpoint, 1, "keep").await,
        "approved"
    );
    assert_eq!(post("intake", no_key, &source_verifier, "\n").await.0, 409);
    let rotate = Uuid::new_v4();
    let new_key = "synthetic-replacement-key";
    let body = format!("{new_key}\n");
    assert_eq!(
        edit(rotate, &body, "Renamed", new_endpoint, 1, "direct").await,
        "approved"
    );
    let (status, result) = post("intake", rotate, &source_verifier, &body).await;
    assert_eq!(status, 200);
    assert!(!result.to_string().contains(new_key));
    assert_eq!(result["data"], receipt(rotate).await);
    assert_eq!(
        &*vault.read(source, Purpose::Provider, 2).await.unwrap(),
        new_key.as_bytes()
    );
    assert!(vault.read(source, Purpose::Provider, 1).await.is_err());
    assert!(vault.read(source, Purpose::Proxy, 1).await.is_err());
    assert_eq!(inventory().await.unwrap()["items"][0]["source_count"], 0);
    assert_eq!(
        configuration(&SESSION).await.unwrap(),
        json!({"source_id":source,"revision":"2","label":"Renamed","endpoint":new_endpoint,
            "proxied":false,"proxy_id":null,"route_editable":true})
    );
    let unavailable = Uuid::new_v4();
    assert_eq!(
        edit(unavailable, &body, "Renamed", new_endpoint, 2, "keep").await,
        "approved"
    );
    assert_eq!(vault.revoke(source, Purpose::Provider, 2).await.unwrap(), 3);
    assert_eq!(
        post("intake", unavailable, &source_verifier, &body).await.0,
        409
    );
    assert_eq!(configuration(&SESSION).await.unwrap(), json!({}));
    assert_eq!(vault.collect_unreferenced().await.unwrap(), 3);
}

async fn check_proxy_inventory(admin: &PgPool, iid: Uuid, owner: Uuid, copied: Uuid) {
    let mut tx = admin.begin().await.unwrap();
    let [trashed, revoked] = std::array::from_fn(|_| Uuid::new_v4());
    let removed = Uuid::from_u128(1);
    // Lower IDs fill a page before the copied source. Filter before taking the cursor.
    sqlx::query(
        "WITH fixture AS (SELECT marker_digest FROM relay_hosted.vault_bindings WHERE installation_id=$1)
         INSERT INTO relay_hosted.connection_secret_slots
         (installation_id,connection_id,purpose,revision,generation,manifest_digest)
         SELECT $1::uuid,lpad(to_hex(n),32,'0')::uuid,'provider',1,gen_random_uuid(),marker_digest
         FROM generate_series(2,40) n CROSS JOIN fixture
         UNION ALL
         SELECT $1,id,purpose,CASE WHEN id=$4 THEN 2 ELSE 1 END,
           CASE WHEN id<>$4 AND (id<>$3 OR purpose='proxy') THEN gen_random_uuid() END,
           CASE WHEN id<>$4 AND (id<>$3 OR purpose='proxy') THEN marker_digest END
         FROM unnest(ARRAY[$2,$3,$4]::uuid[]) id CROSS JOIN unnest(ARRAY['provider','proxy']) purpose CROSS JOIN fixture",
    )
    .bind(iid)
    .bind(trashed)
    .bind(revoked)
    .bind(removed)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.source_serving_changes
         (installation_id,source_id,revision,operation_id,actor,paused,changed_at,action,inventory_epoch)
         VALUES ($1,$2,1,gen_random_uuid(),$3,true,now(),'trash',1),
                ($1,$4,1,gen_random_uuid(),$3,true,now(),'trash',1),
                ($1,$4,2,gen_random_uuid(),$3,true,now(),'remove',2)",
    )
    .bind(iid)
    .bind(trashed)
    .bind(owner)
    .bind(removed)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("SET LOCAL ROLE fixture_runtime")
        .execute(&mut *tx)
        .await
        .unwrap();

    let read = |view: &'static str, tag: &[u8; 32], after: Option<Uuid>| {
        sqlx::query_scalar::<_, Option<Value>>("SELECT relay_hosted.owner_connections($1,$2,$3,$4)")
            .bind(ORIGIN)
            .bind(tag.to_vec())
            .bind(after)
            .bind(view)
    };
    let api = read("api", &SESSION, None)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(api["items"].as_array().unwrap().len(), 32);
    assert_eq!(api["items"][0]["id"], json!(Uuid::from_u128(2)));
    assert_eq!(api["next_after"], json!(Uuid::from_u128(33)));
    assert!(
        api["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["proxy_bound"] == false)
    );
    let trash = read("trash", &SESSION, None)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(trash["items"].as_array().unwrap().len(), 1);
    assert_eq!(trash["items"][0]["id"], json!(trashed));
    assert_eq!(trash["next_after"], Value::Null);
    let page = read("proxies", &SESSION, None)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["id"], json!(copied));
    assert_eq!(page["items"][0]["proxy_bound"], true);
    assert_eq!(page["next_after"], Value::Null);
    assert!(!page.to_string().contains("fixture-password"));
    assert_eq!(
        read("proxies", &SESSION, Some(copied))
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        Some(json!({"items": [], "next_after": null}))
    );
    assert_eq!(
        read("proxies", &[0; 32], None)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        None
    );
    tx.rollback().await.unwrap();
}

async fn passkey_revision(admin: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT revision FROM relay_hosted.admin_credentials")
        .fetch_one(admin)
        .await
        .unwrap()
}

async fn check_shared_proxy_bindings(
    admin: &PgPool,
    runtime: &PgPool,
    vault: &Vault,
    target: &Destination,
    worker: &str,
) {
    let http = Client::builder().no_proxy().build().unwrap();
    let approve = async |binding, url: &str| {
        let mut proxy = CopyProxy::from_route(url).unwrap();
        proxy.binding_id = Some(binding);
        let key = CopyKey::create(
            target,
            CopyPlan {
                origin: ORIGIN.to_owned(),
                installation_id: target.installation(),
                device_id: target.device(),
                operation_id: Uuid::new_v4(),
                source_id: Uuid::new_v4(),
                label: "Shared proxy fixture".into(),
                endpoint: ENDPOINT.into(),
                proxy: Some(proxy),
            },
            PROVIDER,
            Some(url),
        )
        .unwrap();
        assert_eq!(
            review(
                runtime,
                key.review().clone(),
                &SESSION,
                Some(2),
                Some(passkey_revision(admin).await)
            )
            .await["state"],
            "applied"
        );
        key
    };
    let status = async |key: &CopyKey| {
        http.get(format!("{worker}{COPY_STATUS_PATH}"))
            .bearer_auth(proof(key).as_str())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let submit = async |key: &CopyKey, url: &str| {
        state(
            http.post(format!("{worker}{COPY_COMMIT_PATH}"))
                .bearer_auth(proof(key).as_str())
                .header("content-type", "application/octet-stream")
                .body(format!("{PROVIDER}\n{url}"))
                .send()
                .await
                .unwrap(),
        )
        .await
    };
    let stored = |source| async move {
        sqlx::query_as::<_, (Uuid, Uuid)>(
            "SELECT shared_proxy_id,generation FROM relay_hosted.connection_secret_slots
             WHERE (connection_id,purpose)=($1,'proxy') AND generation IS NOT NULL",
        )
        .bind(source)
        .fetch_optional(admin)
        .await
        .unwrap()
    };

    let binding = Uuid::new_v4();
    let a = approve(binding, PROXY).await;
    let b = approve(binding, PROXY).await;
    let a_id = a.review().plan.source_id;
    let b_id = b.review().plan.source_id;
    assert_eq!(status(&b).await["data"]["reuse_proxy"], Value::Null);
    assert_eq!(submit(&b, "").await, "conflict");
    assert!(stored(b_id).await.is_none());
    assert_eq!(submit(&a, PROXY).await, "committed");
    let a_slot = stored(a_id).await.unwrap();
    assert_eq!(status(&b).await["data"]["reuse_proxy"], true);

    let toggle_route_tag = || {
        sqlx::query(
            "UPDATE relay_hosted.desktop_copy_proxies
             SET route_tag=set_byte(route_tag,0,get_byte(route_tag,0) # 1)
             WHERE proxy_id=$1",
        )
        .bind(a_slot.0)
        .execute(admin)
    };
    toggle_route_tag().await.unwrap();
    assert_eq!(submit(&b, "").await, "conflict");
    assert!(stored(b_id).await.is_none());
    toggle_route_tag().await.unwrap();

    assert_eq!(submit(&b, "").await, "committed");
    assert_eq!(status(&b).await["data"]["reuse_proxy"], Value::Null);
    assert_eq!(stored(b_id).await, Some(a_slot));
    assert_ne!(a_slot.0, binding);
    let uploaded_again = approve(binding, PROXY).await;
    let uploaded_id = uploaded_again.review().plan.source_id;
    assert_eq!(submit(&uploaded_again, PROXY).await, "committed");
    assert_eq!(stored(uploaded_id).await, Some(a_slot));
    vault.revoke(uploaded_id, Purpose::Proxy, 1).await.unwrap();

    const OTHER: &str = "http://fixture-proxy:other-password@127.0.0.1:9080/";
    let mismatch = approve(binding, OTHER).await;
    assert_eq!(submit(&mismatch, "").await, "conflict");
    assert_eq!(submit(&mismatch, OTHER).await, "conflict");
    assert!(
        vault
            .read(mismatch.review().plan.source_id, Purpose::Provider, 1)
            .await
            .is_err()
    );
    let unrelated = approve(Uuid::new_v4(), OTHER).await;
    assert_eq!(status(&unrelated).await["data"]["reuse_proxy"], Value::Null);
    assert_eq!(submit(&unrelated, OTHER).await, "committed");
    let other_id = unrelated.review().plan.source_id;
    let other_slot = stored(other_id).await.unwrap();
    assert_ne!(other_slot.0, a_slot.0);
    assert_ne!(other_slot.1, a_slot.1);
    assert_eq!(
        &*vault.read(other_id, Purpose::Proxy, 1).await.unwrap(),
        OTHER.as_bytes()
    );
    assert!(
        vault
            .put(a_id, Purpose::Proxy, 1, OTHER.as_bytes())
            .await
            .is_err()
    );

    vault.revoke(a_id, Purpose::Proxy, 1).await.unwrap();
    assert!(vault.read(a_id, Purpose::Proxy, 1).await.is_err());
    assert_eq!(vault.collect_unreferenced().await.unwrap(), 0);
    assert_eq!(
        &*vault.read(b_id, Purpose::Proxy, 1).await.unwrap(),
        PROXY.as_bytes()
    );
    vault.revoke(b_id, Purpose::Proxy, 1).await.unwrap();
    assert_eq!(vault.collect_unreferenced().await.unwrap(), 1);
    assert_eq!(submit(&mismatch, OTHER).await, "conflict");

    let reopened = approve(binding, PROXY).await;
    let reopened_id = reopened.review().plan.source_id;
    assert_eq!(status(&reopened).await["data"]["reuse_proxy"], Value::Null);
    assert_eq!(submit(&reopened, "").await, "conflict");
    assert!(stored(reopened_id).await.is_none());
    assert_eq!(submit(&reopened, PROXY).await, "committed");
    let reopened_slot = stored(reopened_id).await.unwrap();
    assert_eq!(reopened_slot.0, a_slot.0);
    assert_ne!(reopened_slot.1, a_slot.1);
    assert_eq!(
        &*vault.read(reopened_id, Purpose::Proxy, 1).await.unwrap(),
        PROXY.as_bytes()
    );
    assert!(stored(b_id).await.is_none());
    assert_eq!(stored(other_id).await, Some(other_slot));
    assert_eq!(vault.collect_unreferenced().await.unwrap(), 0);

    assert!(
        sqlx::query("SELECT route_tag FROM relay_hosted.desktop_copy_proxies")
            .execute(runtime)
            .await
            .is_err()
    );
}

async fn check_intake_expiry(admin: &PgPool, runtime: &PgPool, iid: Uuid, owner: Uuid) {
    let [expired, active, saved, cancelled] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::query(
        "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,actor,confirmed_by_passkey_id,
             label,endpoint,models,proxied,session_tag,verifier_digest,payload_mac,expires_at,committed_at,cancelled_at)
         SELECT $1,op,$2,k.passkey_id,'Expiry fixture','https://provider.example/v1','{}',false,
             tag,tag,tag,stamp+CASE WHEN n=2 THEN interval '2 minutes' ELSE interval '-1 minute' END,
             CASE WHEN n=3 THEN stamp-interval '2 minutes' END,CASE WHEN n=4 THEN stamp-interval '2 minutes' END
         FROM unnest($3::uuid[]) WITH ORDINALITY AS ops(op,n)
         JOIN relay_hosted.admin_credentials k ON k.user_id=$2
         CROSS JOIN LATERAL (SELECT statement_timestamp() AS stamp,
             CASE WHEN n<=2 THEN decode(repeat('0a',32),'hex') END AS tag) args",
    )
    .bind(iid)
    .bind(owner)
    .bind([expired, active, saved, cancelled].as_slice())
    .execute(admin)
    .await
    .unwrap();
    let mut upload = admin.begin().await.unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('web-source-intake:'||$1::uuid::text,0))",
    )
    .bind(iid)
    .execute(&mut *upload)
    .await
    .unwrap();
    let sweep = || async {
        sqlx::query_scalar::<_, i32>("SELECT relay_hosted.prune_web_source_intakes()")
            .fetch_one(runtime)
            .await
            .unwrap()
    };
    assert_eq!(sweep().await, 0);
    upload.rollback().await.unwrap();
    assert_eq!(sweep().await, 1);
    assert_eq!(sweep().await, 0);
    for (op, expected) in [
        (expired, "not_saved"),
        (active, "pending"),
        (saved, "saved"),
        (cancelled, "cancelled"),
    ] {
        let receipt: Value = sqlx::query_scalar("SELECT relay_hosted.web_source_receipt($1,$2,$3)")
            .bind(ORIGIN)
            .bind(SESSION.as_slice())
            .bind(op)
            .fetch_one(runtime)
            .await
            .unwrap();
        assert_eq!(receipt["state"], expected);
    }
}
