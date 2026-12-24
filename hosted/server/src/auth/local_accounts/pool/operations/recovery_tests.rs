use super::*;
use crate::{
    auth::{self, local_accounts::store::fixture_store},
    config::Config,
    test_cluster::Cluster,
};
use axum::{
    body::{Body, to_bytes},
    http::header,
};
use serde_json::json;
use std::path::Path as FsPath;

const ORIGIN: &str = "https://localhost:14742";
const CHECKPOINT: &str = "RELAY_TEST_ACCOUNT_EDIT_CHECKPOINT";
const CRASH: i32 = 73;
const ROOT: &str = "/api/hosted/v1/admin/local-accounts";

async fn owner(
    cluster: &Cluster,
    workspace: Arc<Workspace>,
) -> (sqlx::PgPool, App, hmac::Tag, HeaderMap) {
    let (boot, mut state, token) =
        auth::tests::owner_state(cluster, config(), Default::default(), None).await;
    let admin = state.auth.as_mut().unwrap();
    admin.local_accounts = Some(workspace);
    let tag = admin.session_tag(&token);
    let mut headers = HeaderMap::new();
    headers.insert(header::ORIGIN, ORIGIN.parse().unwrap());
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert(
        header::COOKIE,
        format!("{}={}", auth::SESSION, hex::encode(token.as_ref()))
            .parse()
            .unwrap(),
    );
    headers.insert(
        "x-relay-csrf",
        hex::encode(admin.csrf_tag(&token).as_ref())
            .parse()
            .unwrap(),
    );
    (boot, Arc::new(state), tag, headers)
}

fn customer_cookie(headers: &HeaderMap) -> axum::http::HeaderValue {
    headers[header::COOKIE]
        .to_str()
        .unwrap()
        .replace(auth::SESSION, "__Host-relay_customer")
        .parse()
        .unwrap()
}

fn open(root: &FsPath) -> Arc<Workspace> {
    let store = Arc::new(Mutex::new(fixture_store(root)));
    Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(|row, _, _, _| {
                Probe::Models(Ok(row.operating.models.clone().unwrap()))
            }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    })
}

#[test]
fn pending_edits_block_only_the_affected_grant_until_a_decision_or_restart() {
    use super::super::tests::{MODEL, account};

    let root = tempfile::tempdir().unwrap();
    let workspace = open(root.path());
    let (a, b) = {
        let mut store = workspace.store.lock().unwrap();
        let mut a = account(&store);
        let mut b = account(&store);
        a.operating.in_pool = true;
        b.operating.in_pool = true;
        b.operating.models = Some(vec!["another-model".into()]);
        let registration = b.registration.as_mut().unwrap();
        registration.subject = b.id.to_string();
        b.identity = registration.identity_key();
        let ids = [a.id, b.id];
        workspace
            .pool
            .commit(&mut store, vec![a, b], &ids, false)
            .unwrap();
        (ids[0], ids[1])
    };
    for catalog in [false, true] {
        let mut edit = {
            let store = workspace.store.lock().unwrap();
            if catalog {
                let mut order = store.model_order.clone();
                order.enabled_models = Some([MODEL.to_string()].into());
                Change::catalog(
                    &store,
                    CatalogEdit {
                        order,
                        images: Vec::new(),
                        groups: None,
                    },
                )
            } else {
                prepare_membership(
                    &store,
                    MembershipChange {
                        accounts: vec![Target::from(&store.accounts[0])],
                        in_pool: false,
                    },
                )
                .unwrap()
            }
        };
        let ticket = Uuid::new_v4();
        edit.stage(&workspace, ticket).unwrap();
        {
            let store = workspace.store.lock().unwrap();
            let pending = store.pending.as_ref().unwrap();
            assert!(pending.blocks(a));
            assert!(!pending.blocks(b));
            let recovered: Pending =
                serde_json::from_value(serde_json::to_value(pending).unwrap()).unwrap();
            assert!(recovered.blocks(a) && recovered.blocks(b));
        }
        journal::finish(&workspace, ticket, false).unwrap();
        assert!(workspace.store.lock().unwrap().pending.is_none());
        assert_eq!(workspace.pool.member_statuses().len(), 2);
    }
}

// Run only in the disposable child. No database password or session proof
// goes into the process list. Exit without unwinding the file lock or SQL tx.
async fn interrupt_at(checkpoint: &str) -> ! {
    let (ticket, port, password, tag): (Uuid, u16, Uuid, Vec<u8>) =
        serde_json::from_reader(std::io::stdin().lock()).unwrap();
    let root = std::env::current_dir().unwrap();
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("relay-hosted-")
    );
    let workspace = open(&root);
    if checkpoint == "reserved" {
        std::process::exit(CRASH);
    }
    let (inventory, mut change) = {
        let store = workspace.store.lock().unwrap();
        let input = MembershipChange {
            accounts: vec![Target::from(&store.accounts[0])],
            in_pool: true,
        };
        (
            store.inventory_id(),
            prepare_membership(&store, input).unwrap(),
        )
    };
    change.stage(&workspace, ticket).unwrap();
    {
        let store = workspace.store.lock().unwrap();
        assert_eq!(store.pending_ticket(), Some(ticket));
        assert!(!store.accounts[0].operating.in_pool);
        assert_eq!(store.saved_membership(store.accounts[0].id), Some(false));
        assert!(store.save(&store.accounts).is_err());
    }
    if checkpoint == "prepared" {
        std::process::exit(CRASH);
    }
    let db = sqlx::PgPool::connect(&format!(
        "postgresql://fixture_runtime:{}@127.0.0.1:{port}/postgres?sslmode=disable",
        password.simple()
    ))
    .await
    .unwrap();
    let mut tx = db.begin().await.unwrap();
    decide(&mut tx, ORIGIN, &tag, inventory, ticket)
        .await
        .unwrap();
    if checkpoint == "uncommitted" {
        std::process::exit(CRASH);
    }
    tx.commit().await.unwrap();
    if checkpoint == "installed" {
        journal::finish(&workspace, ticket, true).unwrap();
    } else {
        assert_eq!(checkpoint, "committed");
    }
    std::process::exit(CRASH)
}

fn config() -> Config {
    let settings =
        include_str!("../../../../../config.example.toml").replace("http://localhost:1443", ORIGIN);
    Config::parse(&settings).unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn restart_resolves_pending_and_committed_edits_before_serving() {
    use std::process::{Command, Stdio};
    if let Ok(checkpoint) = std::env::var(CHECKPOINT) {
        interrupt_at(&checkpoint).await;
    }
    let cluster = Cluster::new();
    let (boot, state, token) =
        auth::tests::owner_state(&cluster, config(), Default::default(), None).await;
    let tag = state.auth.as_ref().unwrap().session_tag(&token);
    let s = Arc::new(state);
    let mut workspace = open(cluster.temp.path());
    let member = {
        let mut store = workspace.store.lock().unwrap();
        let row = super::super::tests::account(&store);
        let member = json!({
            "id":row.id, "revision":row.operating.revision,
            "rules_revision":row.operating.member_rules.revision
        });
        store.accounts.push(row);
        store.save(&store.accounts).unwrap();
        member
    };
    for checkpoint in [
        "reserved",
        "prepared",
        "uncommitted",
        "committed",
        "installed",
    ] {
        let operation = Uuid::new_v4();
        let mut command: Membership = serde_json::from_value(json!({
            "accounts":[member], "in_pool":true, "operation_id":operation,
        }))
        .unwrap();
        let identity = command.identify(&workspace.store.lock().unwrap()).unwrap();
        let Reservation::New(ticket) = identity.reserve(&s, &tag).await.unwrap() else {
            panic!("expected a new operation")
        };
        let commit = matches!(checkpoint, "committed" | "installed");
        drop(workspace);
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "restart_resolves_pending_and_committed_edits_before_serving",
            ])
            .current_dir(cluster.temp.path())
            .env(CHECKPOINT, checkpoint)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        serde_json::to_writer(
            child.stdin.take().unwrap(),
            &(ticket, cluster.pg_port, &cluster.password, tag.as_ref()),
        )
        .unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(CRASH), "{checkpoint}");
        workspace = open(cluster.temp.path());
        if matches!(checkpoint, "prepared" | "uncommitted" | "committed") {
            let store = workspace.store.lock().unwrap();
            assert_eq!(store.pending_ticket(), Some(ticket));
            assert!(!store.accounts[0].operating.in_pool);
            assert!(workspace.pool.live.lock().unwrap().bindings.is_empty());
        }
        for _ in 0..2 {
            recover(&workspace, &s.pool, ORIGIN).await.unwrap();
            let store = workspace.store.lock().unwrap();
            let row = &store.accounts[0];
            assert_eq!(store.pending_ticket(), None);
            assert_eq!(row.operating.in_pool, commit);
            assert_eq!(store.saved_membership(row.id), Some(commit));
            let live = workspace.pool.live.lock().unwrap();
            assert_eq!(live.bindings.contains_key(&row.id), commit);
        }
        let outcome: String = sqlx::query_scalar(
            "SELECT outcome FROM relay_hosted.account_edits WHERE operation_id=$1",
        )
        .bind(operation)
        .fetch_one(&boot)
        .await
        .unwrap();
        assert_eq!(outcome, if commit { "applied" } else { "rejected" });
        if commit {
            assert!(matches!(identity.reserve(&s, &tag).await.unwrap(),
                Reservation::Applied(replay) if replay == ticket));
            let mut store = workspace.store.lock().unwrap();
            let mut rows = store.accounts.clone();
            rows[0].operating.in_pool = false;
            rows[0].operating.member_rules.revision =
                serde_json::from_value(member["rules_revision"].clone()).unwrap();
            let id = rows[0].id;
            workspace
                .pool
                .commit(&mut store, rows, &[id], false)
                .unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn inventory_contract_separates_local_routes_owner_and_customer_authority() {
    let cluster = Cluster::new();
    let workspace = open(cluster.temp.path());
    let (boot, app, _, headers) = owner(&cluster, workspace.clone()).await;
    let id = {
        let mut store = workspace.store.lock().unwrap();
        let row = super::super::tests::account(&store);
        let id = row.id;
        store.accounts.push(row);
        store.save(&store.accounts).unwrap();
        id
    };
    for origin in [ORIGIN, "https://relay.example"] {
        // Probe the registered method set without executing a transfer or login.
        let router = auth::local_accounts::routes(origin).with_state(app.clone());
        let local = cfg!(feature = "local-account-workspace") && origin == ORIGIN;
        for suffix in [
            "auth/customer/local",
            "admin/local-accounts/import",
            "admin/local-accounts/export",
            "native/account-move",
        ] {
            let request = Request::builder()
                .method("OPTIONS")
                .uri(format!("/api/hosted/v1/{suffix}"))
                .body(Body::empty())
                .unwrap();
            let expected = if local {
                StatusCode::METHOD_NOT_ALLOWED
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                expected,
                "{origin} {suffix}"
            );
        }
    }

    let router = auth::local_accounts::routes(ORIGIN).with_state(app.clone());
    let call = async |suffix: &str, body: Option<serde_json::Value>, proof: &HeaderMap| {
        let path = format!("{ROOT}{suffix}");
        let mut request = match body {
            Some(value) => Request::post(path).body(Body::from(value.to_string())),
            None => Request::get(path).body(Body::empty()),
        }
        .unwrap();
        *request.headers_mut() = proof.clone();
        router.clone().oneshot(request).await.unwrap()
    };
    let mut customer = headers.clone();
    customer.insert(header::COOKIE, customer_cookie(&headers));
    let member = format!("/{id}/member");
    let paths = ["", &member, "/rotation", "/automations"];
    for suffix in paths {
        assert_eq!(call(suffix, None, &headers).await.status(), StatusCode::OK);
        assert_eq!(
            call(suffix, None, &customer).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let identities = async |proof: &HeaderMap| {
        call("/identities", Some(json!({"ids":[id]})), proof)
            .await
            .status()
    };
    assert_eq!(identities(&headers).await, StatusCode::OK);
    assert_eq!(identities(&customer).await, StatusCode::UNAUTHORIZED);
    for (path, body) in [
        ("/synthetic-private-value/member", None),
        ("/operations/synthetic-private-value", None),
        ("/sign-in/synthetic-private-value", None),
        ("/synthetic-private-value/settings", Some(json!({}))),
    ] {
        let response = call(path, body, &headers).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["error"]["code"], "invalid_path_id");
        assert_eq!(reply["error"]["retryable"], false);
        assert!(!reply.to_string().contains("synthetic-private-value"));
    }
    let absent = format!("/{}/member", Uuid::new_v4());
    assert_eq!(
        call(&absent, None, &headers).await.status(),
        StatusCode::NOT_FOUND
    );
    for (content_type, body, status) in [
        ("application/json", "{".to_owned(), 400),
        ("application/json", " ".repeat(65_537), 413),
        ("text/plain", "{}".to_owned(), 415),
        (
            "application/json",
            json!({"ids":["synthetic-private-value"]}).to_string(),
            422,
        ),
    ] {
        let mut req = Request::post(format!("{ROOT}/identities"))
            .body(Body::from(body))
            .unwrap();
        *req.headers_mut() = headers.clone();
        req.headers_mut()
            .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
        let response = router.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let failure = &reply["error"];
        assert_eq!(failure["code"], "invalid_request_body");
        assert_eq!(failure["retryable"], false);
        assert!(Uuid::parse_str(failure["request_id"].as_str().unwrap()).is_ok());
        assert!(!reply.to_string().contains("synthetic-private-value"));
    }
    for missing in ["origin", "x-relay-csrf"] {
        let mut incomplete = headers.clone();
        incomplete.remove(missing);
        assert_eq!(identities(&incomplete).await, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        call("/identities", Some(json!({"ids":[]})), &headers)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE relay_hosted.admin_sessions SET expires_at=now()-interval '1 second'")
        .execute(&boot)
        .await
        .unwrap();
    for suffix in paths {
        assert_eq!(
            call(suffix, None, &headers).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(identities(&headers).await, StatusCode::UNAUTHORIZED);
}

#[cfg(feature = "local-account-workspace")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn local_move_requires_owner_trust_and_the_original_workspace() {
    use zenith_relay_core::accounts::handoff;

    let cluster = Cluster::new();
    let workspace = open(cluster.temp.path());
    let (boot, app, _, headers) = owner(&cluster, workspace.clone()).await;
    let router = auth::local_accounts::routes(ORIGIN).with_state(app);
    let status = async |cookie: Option<&axum::http::HeaderValue>| {
        let mut request = Request::get(handoff::PATH).header(handoff::NATIVE_HEADER, "1");
        if let Some(value) = cookie {
            request = request.header(header::COOKIE, value);
        }
        router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    };
    let session = Some(&headers[header::COOKIE]);
    let customer = customer_cookie(&headers);
    for proof in [None, Some(&customer)] {
        assert_eq!(status(proof).await.status(), StatusCode::UNAUTHORIZED);
    }
    // Desktop treats a successful status as permission to retire the selected
    // local cards before sending the protected batch. Check policy first.
    let denied = status(session).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let bytes = to_bytes(denied.into_body(), 1024).await.unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["error"]["code"], "trusted_desktop_required");
    assert!(reply.get("data").is_none());
    let policy = async |strict: bool| {
        sqlx::query("UPDATE relay_hosted.desktop_auth_policy SET strict=$1")
            .bind(strict)
            .execute(&boot)
            .await
            .unwrap();
    };
    policy(false).await;
    let local = status(session).await;
    assert_eq!(local.status(), StatusCode::OK);
    assert_eq!(local.headers()[header::CACHE_CONTROL], "no-store");
    let bytes = to_bytes(local.into_body(), 1024).await.unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let id = Uuid::parse_str(reply["data"].as_str().unwrap()).unwrap();

    // No operation was parked. Only the correct workspace should get as far
    // as resolving the operation, and only in the compatible policy.
    let operation = Uuid::new_v4();
    let finish = async |workspace: Uuid, expected: StatusCode, code: &str| {
        let body = serde_json::to_vec(&handoff::Request {
            workspace,
            operation,
            action: handoff::Action::Finish,
        })
        .unwrap();
        let request = Request::post(handoff::PATH)
            .header(header::CONTENT_TYPE, "application/json")
            .header(handoff::NATIVE_HEADER, "1")
            .header(header::COOKIE, &headers[header::COOKIE])
            .body(Body::from(body))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["error"]["code"], code);
        assert!(!reply.to_string().contains(&id.to_string()));
    };
    policy(true).await;
    finish(id, StatusCode::FORBIDDEN, "trusted_desktop_required").await;
    policy(false).await;
    finish(Uuid::new_v4(), StatusCode::CONFLICT, handoff::UNAVAILABLE).await;
    finish(id, StatusCode::CONFLICT, handoff::CONFLICT).await;
    sqlx::query("UPDATE relay_hosted.admin_sessions SET expires_at=now()-interval '1 second'")
        .execute(&boot)
        .await
        .unwrap();
    assert_eq!(status(session).await.status(), StatusCode::UNAUTHORIZED);
    assert!(workspace.store.lock().unwrap().moves.is_empty());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_tabs_share_a_receipt_without_replaying_an_old_membership() {
    use crate::auth::local_accounts;
    let cluster = Cluster::new();
    let workspace = open(cluster.temp.path());
    let (boot, app, tag, headers) = owner(&cluster, workspace.clone()).await;
    let mut members = Vec::new();
    {
        let mut store = workspace.store.lock().unwrap();
        for _ in 0..2 {
            let mut row = super::super::tests::account(&store);
            let grant = row.registration.as_mut().unwrap();
            grant.subject = row.id.to_string();
            row.identity = grant.identity_key();
            members.push(json!({
                "id":row.id, "revision":row.operating.revision,
                "rules_revision":row.operating.member_rules.revision,
            }));
            store.accounts.push(row);
        }
        store.save(&store.accounts).unwrap();
    }
    let db = app.pool.clone();
    let router = local_accounts::routes(ORIGIN).with_state(app.clone());
    let operation = Uuid::new_v4();
    let receipt = async |id: Uuid, expected: StatusCode| {
        let mut req = Request::get(format!("{ROOT}/operations/{id}"))
            .body(Body::empty())
            .unwrap();
        *req.headers_mut() = headers.clone();
        let res = router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), expected);
        let reply: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 2048).await.unwrap()).unwrap();
        reply["data"].clone()
    };
    assert!(receipt(operation, StatusCode::NOT_FOUND).await.is_null());
    let call = async |body: Option<serde_json::Value>, authorized: bool| {
        let mut req = if let Some(body) = body {
            Request::post(format!("{ROOT}/membership")).body(Body::from(body.to_string()))
        } else {
            Request::get(format!("{ROOT}/operations/{operation}")).body(Body::empty())
        }
        .unwrap();
        if authorized {
            *req.headers_mut() = headers.clone();
        }
        router.clone().oneshot(req).await.unwrap()
    };
    let addition = json!({"operation_id":operation,"accounts":members,"in_pool":true});
    let mut reordered = addition.clone();
    reordered["accounts"].as_array_mut().unwrap().reverse();
    let (a, b) = tokio::join!(
        call(Some(addition.clone()), true),
        call(Some(reordered), true)
    );
    assert_eq!(a.status(), StatusCode::NO_CONTENT);
    assert_eq!(b.status(), StatusCode::NO_CONTENT);
    drop((a, b));
    assert_eq!(
        receipt(operation, StatusCode::OK).await,
        json!({"operation_id":operation,"status":"applied"})
    );
    assert_eq!(call(None, false).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.account_edits")
            .fetch_one(&boot)
            .await
            .unwrap(),
        1
    );
    // A valid operation UUID is neither authority nor a cross-store lookup key.
    // The runtime role must use the scoped routines, not the underlying table.
    let inventory = workspace.store.lock().unwrap().inventory_id();
    let read = async |origin: &str, verifier: &[u8], store: Uuid| {
        sqlx::query_scalar::<_, String>(
            "SELECT outcome FROM relay_hosted.read_account_edit($1,$2,$3,$4)",
        )
        .bind(origin)
        .bind(verifier)
        .bind(store)
        .bind(operation)
        .fetch_optional(&db)
        .await
        .unwrap()
    };
    assert_eq!(
        read(ORIGIN, tag.as_ref(), inventory).await.as_deref(),
        Some("applied")
    );
    assert!(read(ORIGIN, tag.as_ref(), Uuid::new_v4()).await.is_none());
    assert!(read(ORIGIN, &[0; 32], inventory).await.is_none());
    assert!(
        read("https://localhost:14743", tag.as_ref(), inventory)
            .await
            .is_none()
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT has_table_privilege(current_user, 'relay_hosted.account_edits', 'SELECT,INSERT,UPDATE,DELETE')",
    ).fetch_one(&db).await.unwrap());
    let mut remove = addition.clone();
    remove["in_pool"] = json!(false);
    assert_eq!(
        call(Some(remove.clone()), true).await.status(),
        StatusCode::CONFLICT
    );
    let stale = Uuid::new_v4();
    remove["operation_id"] = json!(stale);
    assert_eq!(
        call(Some(remove.clone()), true).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        receipt(stale, StatusCode::OK).await,
        json!({"operation_id":stale,"status":"rejected"})
    );
    {
        let store = workspace.store.lock().unwrap();
        for (index, row) in store.accounts.iter().enumerate() {
            assert!(row.operating.in_pool);
            remove["accounts"][index]["rules_revision"] =
                json!(row.operating.member_rules.revision);
        }
    }
    remove["operation_id"] = json!(Uuid::new_v4());
    assert_eq!(
        call(Some(remove), true).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(Some(addition), true).await.status(),
        StatusCode::NO_CONTENT
    );
    let next = Uuid::new_v4();
    let (mut change, identity) = {
        let store = workspace.store.lock().unwrap();
        assert!(store.accounts.iter().all(|row| !row.operating.in_pool));
        let row = &store.accounts[0];
        let mut edit = Membership {
            operation_id: Some(next),
            in_pool: true,
            accounts: vec![Member {
                id: row.id,
                revision: row.operating.revision,
                rules_revision: Some(row.operating.member_rules.revision),
            }],
        };
        let identity = edit.identify(&store).unwrap();
        (edit.prepare(&store).unwrap(), identity)
    };
    let Reservation::New(ticket) = identity.reserve(&app, &tag).await.unwrap() else {
        panic!("expected a new operation")
    };
    change.stage(&workspace, ticket).unwrap();
    assert_eq!(
        receipt(next, StatusCode::OK).await,
        json!({"operation_id":next,"status":"pending"})
    );
    // A revocation that wins the race to the session lock invalidates the
    // prepared decision. Recovery must still be possible without that session.
    sqlx::query(
        "UPDATE relay_hosted.admin_assignments SET revoked_at=clock_timestamp() WHERE role='owner'",
    )
    .execute(&boot)
    .await
    .unwrap();
    let mut tx = db.begin().await.unwrap();
    let refused = decide(&mut tx, ORIGIN, tag.as_ref(), inventory, ticket)
        .await
        .unwrap_err();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    tx.rollback().await.unwrap();
    assert!(!recover(&workspace, &db, ORIGIN).await.unwrap());
    {
        let store = workspace.store.lock().unwrap();
        assert_eq!(store.pending_ticket(), None);
        assert_eq!(store.saved_membership(change.ids[0]), Some(false));
        assert!(store.accounts.iter().all(|row| !row.operating.in_pool));
    }
    assert!(!call(None, true).await.status().is_success());
    assert!(read(ORIGIN, tag.as_ref(), inventory).await.is_none());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn removal_and_restore_have_receipts_and_never_restore_admission() {
    let cluster = Cluster::new();
    let workspace = open(cluster.temp.path());
    let (boot, app, _, headers) = owner(&cluster, workspace.clone()).await;
    let router = auth::local_accounts::routes(ORIGIN).with_state(app.clone());
    let (id, revision) = {
        let mut store = workspace.store.lock().unwrap();
        let mut row = super::super::tests::account(&store);
        let id = row.id;
        row.operating.in_pool = true;
        workspace
            .pool
            .commit(&mut store, vec![row], &[id], false)
            .unwrap();
        (id, store.trash_revision(id).unwrap())
    };
    let edit = async |body: serde_json::Value, expected: StatusCode| {
        let mut request = Request::post(format!("{ROOT}/{id}/disposition"))
            .body(Body::from(body.to_string()))
            .unwrap();
        *request.headers_mut() = headers.clone();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
    };
    let trash = Uuid::new_v4();
    let remove = json!({"action":"trash","revision":revision,"operation_id":trash});
    let mut invalid = remove.clone();
    invalid["in_pool"] = json!(true);
    edit(invalid, StatusCode::UNPROCESSABLE_ENTITY).await;
    edit(remove.clone(), StatusCode::NO_CONTENT).await;
    let trash_id = {
        let store = workspace.store.lock().unwrap();
        assert!(store.active_account(id).is_none());
        assert_eq!(store.saved_membership(id), Some(false));
        store.accounts[0].trash.unwrap().id
    };
    // A previous client does not include an operation ID.
    edit(
        json!({"action":"restore","trash_id":trash_id}),
        StatusCode::NO_CONTENT,
    )
    .await;
    edit(remove, StatusCode::NO_CONTENT).await;
    let next = {
        let store = workspace.store.lock().unwrap();
        let row = store.active_account(id).unwrap();
        assert!(!row.operating.enabled && !row.operating.in_pool);
        store.trash_revision(id).unwrap()
    };
    edit(
        json!({"action":"trash","revision":next}),
        StatusCode::NO_CONTENT,
    )
    .await;
    let trash_id = workspace.store.lock().unwrap().accounts[0]
        .trash
        .unwrap()
        .id;
    let purge = Uuid::new_v4();
    for _ in 0..2 {
        edit(
            json!({"operation_id":purge,"action":"purge","trash_id":trash_id}),
            StatusCode::NO_CONTENT,
        )
        .await;
        assert!(workspace.store.lock().unwrap().accounts.is_empty());
    }
    let applied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.account_edits WHERE outcome='applied'",
    )
    .fetch_one(&boot)
    .await
    .unwrap();
    assert_eq!(applied, 4);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_missing_receipt_cannot_release_an_ambiguous_withdrawal() {
    let cluster = Cluster::new();
    let workspace = open(cluster.temp.path());
    let (_, app, _, _) = owner(&cluster, workspace.clone()).await;
    let mut change = {
        let mut store = workspace.store.lock().unwrap();
        let mut row = super::super::tests::account(&store);
        row.operating.in_pool = true;
        let target = Target::from(&row);
        workspace
            .pool
            .commit(&mut store, vec![row], &[target.id], false)
            .unwrap();
        prepare_membership(
            &store,
            MembershipChange {
                accounts: vec![target],
                in_pool: false,
            },
        )
        .unwrap()
    };
    let ticket = Uuid::new_v4();
    change.stage(&workspace, ticket).unwrap();
    // Simulate restoring a database backup older than the inventory. Neither
    // a failed read nor a retry can authorize the old or the new state.
    for _ in 0..2 {
        assert!(recover(&workspace, &app.pool, ORIGIN).await.is_err());
        let req = Request::get("/v1/models").body(Body::empty()).unwrap();
        assert_eq!(
            inference(State(app.clone()), req).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let store = workspace.store.lock().unwrap();
        assert_eq!(store.pending_ticket(), Some(ticket));
        assert_eq!(store.saved_membership(change.ids[0]), Some(true));
        assert!(store.save(&store.accounts).is_err());
    }
}

#[tokio::test]
async fn deletion_and_pricing_invalidate_older_preparations() {
    use crate::auth::local_accounts::store::Disposition;
    let root = tempfile::tempdir().unwrap();
    let workspace = open(root.path());
    let id = {
        let mut store = workspace.store.lock().unwrap();
        let row = super::super::tests::account(&store);
        let id = row.id;
        store.accounts.push(row);
        store.save(&store.accounts).unwrap();
        id
    };
    for delete in [false, true] {
        let mut change = {
            let mut store = workspace.store.lock().unwrap();
            let input = MembershipChange {
                accounts: vec![Target::from(&store.accounts[0])],
                in_pool: true,
            };
            let change = prepare_membership(&store, input).unwrap();
            if delete {
                let revision = store.trash_revision(id).unwrap();
                store
                    .change_disposition(id, Disposition::Trash { revision }, now_ms())
                    .unwrap();
            } else {
                let mut order = store.model_order.clone();
                order.revision = Uuid::new_v4();
                order
                    .sale_discounts
                    .models
                    .insert(super::super::tests::MODEL.into(), 1000);
                store.save_model_order(order).unwrap();
            }
            change
        };
        assert_eq!(
            change
                .stage(&workspace, Uuid::new_v4())
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
        let store = workspace.store.lock().unwrap();
        assert_eq!(store.pending_ticket(), None);
        assert_eq!(store.saved_membership(id), Some(false));
        assert_eq!(store.active_account(id).is_none(), delete);
        assert!(workspace.pool.live.lock().unwrap().bindings.is_empty());
    }
}
