use super::*;
use crate::auth::local_accounts::store::{
    Credential, Disposition, Operating, fixed_client_identity, fixture_store,
};
use axum::body::{Body, to_bytes};
use axum::http::header;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use zenith_relay_core::{
    accounts::{
        AccountAuthState, AccountHealthState, TokenRefresh, TokenRefreshAdapter,
        TokenRefreshFailure, TokenRefreshFailureKind,
    },
    providers::chatgpt::{CodexSubscriptionMetadata, CodexSubscriptionRead, SiwcRegistration},
    quota::QuotaRefreshFailure,
    scheduler::refresh::RefreshKind,
};

const ORIGIN: &str = "https://localhost:14742";
pub(super) const MODEL: &str = "gpt-local-fixture";

mod access;
mod inventory_capacity;
mod live_edits;

pub(super) fn account(store: &Store) -> Account {
    let now = now_ms();
    let registration = SiwcRegistration {
        client_id: "oaiapp_fixture".into(),
        host_id: store.host_id.clone(),
        issuer: "https://auth.openai.com".into(),
        subject: "fixture-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    };
    Account {
        id: Uuid::new_v4(),
        identity: registration.identity_key(),
        label: "Local fixture".into(),
        method: OAuthClientKind::Siwc,
        plan: Some("plus".into()),
        registration: Some(registration),
        credential: Some(Credential {
            access: "synthetic-fixture-access".into(),
            refresh: None,
            id: None,
            expires_ms: Some(now + 600_000),
        }),
        note: String::new(),
        imported_proxy_endpoint: None,
        login_notes: Default::default(),
        created_ms: now,
        authorized_ms: Some(now),
        trash: None,
        operating: Operating {
            models: Some(vec![MODEL.into()]),
            auth: AccountAuthState::Active,
            health: AccountHealthState::Healthy,
            ..Default::default()
        },
    }
}

pub(super) fn native_account(
    store: &Store,
    method: OAuthClientKind,
    access: &str,
    proxy: &str,
) -> Account {
    let claims = json!({"https://api.openai.com/auth": {
        "chatgpt_account_id": "fixture-workspace", "chatgpt_user_id": "fixture-user",
    }});
    let mut row = account(store);
    row.method = method;
    row.identity = fixed_client_identity(
        method,
        Some("fixture-workspace"),
        Some("fixture-user"),
        None,
    )
    .unwrap();
    row.registration = None;
    row.credential = Some(Credential {
        access: access.into(),
        refresh: None,
        expires_ms: Some(now_ms() + 60_000),
        id: Some(format!(
            "e30.{}.fixture",
            URL_SAFE_NO_PAD.encode(claims.to_string())
        )),
    });
    row.operating.proxy = Some(Secret(proxy.into()));
    row
}

#[test]
fn only_the_current_grant_generation_marks_its_card_as_renewing() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = account(&store);
    row.credential.as_mut().unwrap().refresh = Some("fixture-refresh".into());
    let generation = row.stored_credential().unwrap().generation();
    let binding = row.operating.binding.to_string();
    store.accounts.push(row);
    let card = |id: &str, active| {
        super::super::inventory_view(
            &store,
            now_ms(),
            &Default::default(),
            &Default::default(),
            |current| (current == id).then_some(active),
        )["items"][0]
            .clone()
    };
    assert_eq!(card(&binding, generation)["token_renewing"], true);
    assert!(
        card(&binding, generation + 1)
            .get("token_renewing")
            .is_none()
    );
    assert!(card("other", generation).get("token_renewing").is_none());
}

#[test]
fn only_the_bound_connector_can_admit_or_restore_a_saved_grant() {
    let root = tempfile::tempdir().unwrap();
    let store = fixture_store(root.path());
    let mut row = account(&store);
    let auth = Authorization::new(Arc::new(Mutex::new(store)), Default::default()).unwrap();
    row.operating.in_pool = true;
    let grant = row.stored_credential().unwrap();
    row.operating.secret = Some(Secret(grant.to_secret_json().unwrap()));
    row.credential = None;
    assert!(can_admit(&row, now_ms()));
    let disabled =
        serde_json::from_str(r#"{"codex":false,"siwc":false,"excel_bps":false}"#).unwrap();
    assert!(accounts_for_runtime(std::slice::from_ref(&row), disabled).is_empty());
    assert_eq!(
        accounts_for_runtime(std::slice::from_ref(&row), Default::default()).len(),
        1
    );
    for method in [
        OAuthClientKind::Codex,
        OAuthClientKind::ExcelBps,
        OAuthClientKind::Siwc,
    ] {
        row.method = method;
        if method == OAuthClientKind::Siwc {
            row.operating.binding = Uuid::new_v4();
        }
        assert_eq!(row.state(now_ms()), "sign_in_required");
        assert!(auth.register(&row, &grant).is_err());
        assert!(!can_admit(&row, now_ms()));
        assert!(accounts_for_runtime(std::slice::from_ref(&row), Default::default()).is_empty());
    }
}

pub(super) async fn call(
    router: Router,
    path: &str,
    auth: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = axum::http::Request::builder()
        .uri(path)
        .header(header::HOST, "localhost:14742");
    if let Some(key) = auth {
        request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let body = if let Some(body) = body {
        request = request
            .method("POST")
            .header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let response = router.oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn has_model(router: Router, key: &str) -> bool {
    let (status, value) = call(router, "/v1/models", Some(key), None).await;
    assert_eq!(status, StatusCode::OK);
    value["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == MODEL)
}

struct FixtureRenewal {
    binding: Uuid,
    response: Result<TokenRefresh, TokenRefreshFailure>,
    offline_first: bool,
    calls: AtomicUsize,
}

impl TokenRefreshAdapter for FixtureRenewal {
    fn refresh<'a>(
        &'a self,
        account: &'a str,
        token: &'a str,
        _: u64,
    ) -> BoxFuture<'a, Result<TokenRefresh, TokenRefreshFailure>> {
        assert_eq!(account, self.binding.to_string());
        assert_eq!(token, "synthetic-siwc-refresh");
        if self.calls.fetch_add(1, Ordering::Relaxed) == 0 && self.offline_first {
            return Box::pin(async {
                Err(TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "transport",
                ))
            });
        }
        Box::pin(async { self.response.clone() })
    }
}

#[test]
fn renewal_obeys_registration_floor_and_never_schedules_access_only_tokens() {
    let root = tempfile::tempdir().unwrap();
    let mut row = account(&fixture_store(root.path()));
    let now = now_ms();
    assert_eq!(
        refresh::renewal_delay(&row.stored_credential().unwrap(), now),
        None
    );
    row.credential.as_mut().unwrap().refresh = Some("synthetic-siwc-refresh".into());
    row.registration.as_mut().unwrap().earliest_refresh_at_ms = Some(now + 550_000);
    let grant = row.stored_credential().unwrap();
    assert_eq!(refresh::renewal_delay(&grant, now), Some(550_000));
    assert_eq!(refresh::renewal_delay(&grant, now + 600_000), Some(0));
}

#[tokio::test(start_paused = true)]
async fn selected_siwc_renews_without_a_card_read_and_paused_grants_stay_idle() {
    automatic_renewal(false).await;
}

#[tokio::test(start_paused = true)]
async fn a_transient_outage_retries_renewal_without_a_card_read_or_restart() {
    automatic_renewal(true).await;
}

async fn automatic_renewal(offline_first: bool) {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = account(&store);
    let now = now_ms();
    let credential = row.credential.as_mut().unwrap();
    credential.refresh = Some("synthetic-siwc-refresh".into());
    credential.expires_ms = Some(now + 60_000);
    row.operating.enabled = false;
    let expires = now + 3_600_000;
    let renewal = Arc::new(FixtureRenewal {
        binding: row.operating.binding,
        response: Ok(TokenRefresh::new("synthetic-renewed", None, None, Some(expires)).unwrap()),
        offline_first,
        calls: AtomicUsize::new(0),
    });
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let mut pool = Pool::new(store.clone())
        .unwrap()
        .with_probe_reader(|_, _, _, _| panic!("not in pool"));
    pool.auth.refresh = renewal.clone();
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    tokio::time::advance(std::time::Duration::from_secs(120)).await;
    tokio::task::yield_now().await;
    assert_eq!(renewal.calls.load(Ordering::Relaxed), 0);
    let mut progress = workspace.pool.refresh_progress();
    {
        let mut store = workspace.store.lock().unwrap();
        store.accounts[0].operating.enabled = true;
        reconcile_refresh(&workspace, &store);
    }
    if offline_first {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while renewal.calls.load(Ordering::Relaxed) == 0 {
                progress.changed().await.unwrap();
            }
        })
        .await
        .expect("no automatic renewal");
        tokio::time::advance(std::time::Duration::from_secs(55)).await;
        tokio::task::yield_now().await;
        assert_eq!(renewal.calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            workspace.store.lock().unwrap().accounts[0].state(now_ms()),
            "connected"
        );
        tokio::time::advance(std::time::Duration::from_secs(6)).await;
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while workspace.store.lock().unwrap().accounts[0].expires_at_ms() != Some(expires) {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("expiry event did not rotate the selected grant");
    let store = workspace.store.lock().unwrap();
    let saved = store.accounts[0].stored_credential().unwrap();
    assert_eq!(
        refresh::renewal_delay(&saved, now),
        Some(3_600_000 - TOKEN_REFRESH_SKEW_MS)
    );
    assert_eq!(
        renewal.calls.load(Ordering::Relaxed),
        1 + usize::from(offline_first)
    );
}

#[tokio::test(start_paused = true)]
async fn cached_models_are_rechecked_on_start_and_new_models_still_require_access() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = account(&store);
    row.operating.in_pool = true;
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let reads = Arc::new(AtomicUsize::new(0));
    let probes = reads.clone();
    let pool = Pool::new(store.clone())
        .unwrap()
        .with_probe_reader(move |_, _, _, kind| {
            assert_eq!(kind, RefreshKind::Models);
            probes.fetch_add(1, Ordering::Relaxed);
            Probe::Models(Ok(vec!["new-catalog-model".into()]))
        });
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let mut progress = workspace.pool.refresh_progress();
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    tokio::time::timeout(INITIAL_REFRESH_TIMEOUT, async {
        while catalog::snapshot(&workspace).unwrap()["items"][0]["model"] != "new-catalog-model" {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("a cached catalog postponed startup discovery");
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    tokio::time::advance(std::time::Duration::from_secs(90)).await;
    tokio::task::yield_now().await;
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert_eq!(
        catalog::snapshot(&workspace).unwrap()["items"][0]["enabled"],
        false
    );
}

#[tokio::test]
async fn siwc_refresh_renews_its_grant_and_falls_back_to_codex_for_quota() {
    linked_siwc_refresh(false).await;
}

#[tokio::test(start_paused = true)]
async fn catalog_hints_refresh_only_the_live_grant_and_never_grant_model_access() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = native_account(
        &store,
        OAuthClientKind::Codex,
        "fixture",
        "http://fixture.example.test:8080",
    );
    let binding = row.operating.binding.to_string();
    row.operating.in_pool = true;
    store.model_order.enabled_models = Some([MODEL.to_owned()].into());
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let reads = Arc::new(AtomicUsize::new(0));
    let probes = reads.clone();
    let pool = Pool::new(store.clone()).unwrap().with_probe_reader(move |_, _, _, kind| {
        if kind == RefreshKind::Quota {
            return Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                br#"{"rate_limit":{"primary_window":{"used_percent":10,"limit_window_seconds":18000,"reset_after_seconds":1800}}}"#,
                now_ms(),
            ));
        }
        assert_eq!(kind, RefreshKind::Models);
        let first = probes.fetch_add(1, Ordering::Relaxed) == 0;
        Probe::Models(Ok(vec![if first { MODEL } else { "next-model" }.into()]))
    });
    let hints = refresh::RuntimeRefresh::new(&pool.live.lock().unwrap().bindings, &pool.refresh);
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let mut progress = workspace.pool.refresh_progress();
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    tokio::time::timeout(INITIAL_REFRESH_TIMEOUT, async {
        while reads.load(Ordering::Relaxed) == 0 {
            progress.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(has_model(workspace.pool.router(), &workspace.pool.key).await);
    assert!(!hints.catalog_changed("not-the-grant", 0));
    assert!(hints.catalog_changed(&binding, 15_000));
    assert!(hints.catalog_changed(&binding, 30_000));
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while reads.load(Ordering::Relaxed) < 2 {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("catalog change did not wake the scheduler");
    let catalog = catalog::snapshot(&workspace).unwrap();
    let items = catalog["items"].as_array().unwrap();
    assert!(items.iter().all(|row| row["model"] != MODEL));
    let discovered = items
        .iter()
        .find(|row| row["model"] == "next-model")
        .unwrap();
    assert_eq!(discovered["enabled"], false);
    let (status, models) = call(
        workspace.pool.router(),
        "/v1/models",
        Some(&workspace.pool.key),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models["data"], json!([]));
    tokio::time::advance(std::time::Duration::from_secs(35)).await;
    tokio::task::yield_now().await;
    assert_eq!(reads.load(Ordering::Relaxed), 2);
    let mut store = workspace.store.lock().unwrap();
    store.accounts[0].operating.in_pool = false;
    reconcile_refresh(&workspace, &store);
    assert!(!hints.catalog_changed(&binding, 0));
    store.accounts[0].operating.in_pool = true;
    store.accounts[0].operating.revision = Uuid::new_v4();
    reconcile_refresh(&workspace, &store);
    assert!(!hints.catalog_changed(&binding, 0));
}

#[tokio::test]
async fn pooled_siwc_card_updates_the_selected_catalog_with_a_renewed_grant_and_linked_quota() {
    linked_siwc_refresh(true).await;
}

async fn linked_siwc_refresh(in_pool: bool) {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut selected = account(&store);
    selected.operating.in_pool = in_pool;
    let credential = selected.credential.as_mut().unwrap();
    credential.refresh = Some("synthetic-siwc-refresh".into());
    credential.expires_ms = Some(now_ms() - 1000);
    let target = Target::from(&selected);
    let expires = now_ms() + 3_600_000;
    let until = now_ms() + 86_400_000;
    let renewal = Arc::new(FixtureRenewal {
        binding: selected.operating.binding,
        response: Ok(TokenRefresh::new("synthetic-renewed", None, None, Some(expires)).unwrap()),
        offline_first: false,
        calls: AtomicUsize::new(0),
    });
    let excel = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    let codex = native_account(
        &store,
        OAuthClientKind::Codex,
        "fixture-codex",
        "http://codex.example.test:8080",
    );
    store.routes.push(AccountRouteGroup {
        account_ids: [&selected, &excel, &codex]
            .map(|row| row.id.to_string())
            .into(),
        selected_account_id: target.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![selected, excel, codex];
    let store = Arc::new(Mutex::new(store));
    let mut pool = Pool::new(store.clone()).unwrap().with_probe_reader(move |row, credential, token, kind| {
            if kind == RefreshKind::Models {
                assert!(in_pool);
                assert_eq!(row.method, OAuthClientKind::Siwc);
                assert_eq!(token, "synthetic-renewed");
                return Probe::Models(Ok(vec!["refreshed-catalog".into()]));
            }
            assert_eq!(kind, RefreshKind::Quota);
            assert_eq!(credential.provider_account_id(), Some("fixture-workspace"));
            let body: &[u8] = match (row.method, token, row.proxy_endpoint().as_deref()) {
                (OAuthClientKind::ExcelBps, "fixture-excel", Some("http://excel.example.test:8080")) => br#"{"plan_type":"plus"}"#,
                (OAuthClientKind::Codex, "fixture-codex", Some("http://codex.example.test:8080")) => {
                    br#"{"rate_limit":{"primary_window":{"used_percent":20,"limit_window_seconds":18000}}}"#
                }
                _ => panic!("quota must use its own native grant and proxy"),
            };
            Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(body, now_ms()))
    });
    pool.auth.refresh = renewal.clone();
    pool.subscription_reader = Some(Box::new(move |method, token, id, _| {
        assert_eq!(id, "fixture-workspace");
        assert_eq!(
            (method, token),
            if method == OAuthClientKind::ExcelBps {
                (OAuthClientKind::ExcelBps, "fixture-excel")
            } else {
                (OAuthClientKind::Codex, "fixture-codex")
            }
        );
        Ok(CodexSubscriptionRead {
            metadata: CodexSubscriptionMetadata {
                plan_type: Some(
                    if method == OAuthClientKind::ExcelBps {
                        "pro"
                    } else {
                        "plus"
                    }
                    .into(),
                ),
                active_until_ms: Some(until),
                ..Default::default()
            },
            fallback_failure: None,
        })
    }));
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    assert!(refresh::card(&workspace, target).await.is_ok());
    assert!(refresh::card(&workspace, target).await.is_ok());
    assert_eq!(
        renewal.calls.load(Ordering::Relaxed),
        1,
        "a current grant is not rotated"
    );
    let store = workspace.store.lock().unwrap();
    assert!(store.is_selected(target.id));
    let [siwc, excel, codex] = store.accounts.as_slice() else {
        panic!("missing fixtures")
    };
    assert_eq!(
        siwc.operating.models.as_ref().unwrap()[0],
        if in_pool { "refreshed-catalog" } else { MODEL }
    );
    assert_eq!(siwc.expires_at_ms(), Some(expires));
    assert!(siwc.operating.secret.is_some());
    assert!(siwc.operating.quota.updated_at_ms.is_none());
    assert!(
        siwc.operating.subscription.active_until_ms.is_none(),
        "reference data does not modify SIWC"
    );
    assert!(excel.operating.quota.updated_at_ms.is_some());
    assert!(!excel.operating.quota.has_reported_base_quota());
    assert_eq!(
        excel.operating.subscription.active_until_ms, None,
        "conflicting optional metadata"
    );
    assert_eq!(
        codex
            .operating
            .quota
            .primary
            .as_ref()
            .unwrap()
            .available_basis_points,
        Some(8000)
    );
    assert_eq!(codex.operating.subscription.active_until_ms, Some(until));
    let view = super::super::inventory(&store, now_ms());
    let card = &view["items"][0];
    assert_eq!(card["expires_at_ms"], expires);
    let subscription = card["linked_subscriptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["method"] == "codex")
        .unwrap();
    assert_eq!(subscription["plan"], "plus");
    assert_eq!(subscription["active_until_ms"], until);
    assert_eq!(
        subscription["observed_at_ms"].as_u64(),
        codex.operating.subscription.updated_at_ms
    );
    let candidates = workspace.pool.runtime().candidate_runtime_order();
    assert_eq!(candidates.len(), usize::from(in_pool));
    if in_pool {
        assert_eq!(
            candidates[0].candidate_id,
            siwc.operating.binding.to_string()
        );
    }
}

#[tokio::test]
async fn siwc_refresh_checks_the_second_reader_when_excel_has_quota_but_no_subscription_date() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut siwc = account(&store);
    siwc.plan = Some(" Unknown ".into());
    let target = Target::from(&siwc);
    let excel = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    let codex = native_account(
        &store,
        OAuthClientKind::Codex,
        "fixture-codex",
        "http://codex.example.test:8080",
    );
    store.routes.push(AccountRouteGroup {
        account_ids: [&siwc, &excel, &codex].map(|row| row.id.to_string()).into(),
        selected_account_id: target.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![siwc, excel, codex];
    let store = Arc::new(Mutex::new(store));
    let codex_reads = Arc::new(AtomicUsize::new(0));
    let reads = codex_reads.clone();
    let mut pool = Pool::new(store.clone()).unwrap().with_probe_reader(move |row, _, _, kind| {
        assert_eq!(kind, RefreshKind::Quota);
        let body: &[u8] = if row.method == OAuthClientKind::ExcelBps {
            br#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":20,"limit_window_seconds":18000}}}"#
        } else {
            reads.fetch_add(1, Ordering::Relaxed);
            br#"{"plan_type":"plus"}"#
        };
        Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(body, now_ms()))
    });
    let until = now_ms() + 86_400_000;
    pool.subscription_reader = Some(Box::new(move |method, _, _, _| {
        Ok(CodexSubscriptionRead {
            metadata: CodexSubscriptionMetadata {
                plan_type: Some("plus".into()),
                active_until_ms: (method == OAuthClientKind::Codex).then_some(until),
                ..Default::default()
            },
            fallback_failure: None,
        })
    }));
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    assert!(refresh::card(&workspace, target).await.is_ok());
    assert!(refresh::card(&workspace, target).await.is_ok());
    assert_eq!(
        codex_reads.load(Ordering::Relaxed),
        1,
        "a saved matching date needs no second quota read"
    );
    let store = workspace.store.lock().unwrap();
    let inventory = super::super::inventory(&store, now_ms());
    let card = &inventory["items"][0];
    assert_eq!(card["method"], "siwc");
    assert!(card["plan"].is_null() && card["subscription_until_ms"].is_null());
    let excel = &card["linked_quota_readers"][1];
    assert!(
        card["linked_quota_readers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reader| {
                reader["method"] == "excel_bps"
                    && reader["quota"]["primary"]["availableBasisPoints"] == 8000
            }),
        "{excel}"
    );
    assert!(
        card["linked_subscriptions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reader| {
                reader["method"] == "codex"
                    && reader["plan"] == "plus"
                    && reader["active_until_ms"] == until
            })
    );
}

#[tokio::test]
async fn offline_siwc_refresh_keeps_the_login_and_renews_once_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let store = fixture_store(root.path());
    let mut row = account(&store);
    let target = Target::from(&row);
    let binding = row.operating.binding;
    let grant = row.credential.as_mut().unwrap();
    grant.refresh = Some("synthetic-siwc-refresh".into());
    grant.expires_ms = Some(now_ms() - 1_000);
    store.save(&[row]).unwrap();
    drop(store);

    let expires = now_ms() + 3_600_000;
    for offline in [true, false] {
        let store = Arc::new(Mutex::new(fixture_store(root.path())));
        let mut pool = Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(cached_models);
        let renewal = Arc::new(FixtureRenewal {
            binding,
            response: if offline {
                Err(TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "transport",
                ))
            } else {
                Ok(TokenRefresh::new("synthetic-renewed", None, None, Some(expires)).unwrap())
            },
            offline_first: false,
            calls: AtomicUsize::new(0),
        });
        pool.auth.refresh = renewal.clone();
        let workspace = Arc::new(Workspace {
            pool,
            store,
            work: Mutex::default(),
            proxy_vault: None,
        });
        let result = refresh::card(&workspace, target).await;
        if offline {
            assert_eq!(result.err().unwrap().status(), StatusCode::BAD_GATEWAY);
        } else {
            assert!(result.is_ok());
            assert!(refresh::card(&workspace, target).await.is_ok());
        }
        assert_eq!(renewal.calls.load(Ordering::Relaxed), 1);
        drop(workspace);
        let saved = fixture_store(root.path());
        let row = &saved.accounts[0];
        assert_eq!(row.state(now_ms()), "connected");
        assert_eq!(row.operating.auth, AccountAuthState::Active);
        let grant = row.stored_credential().unwrap();
        assert_eq!(grant.generation(), u64::from(!offline));
        assert_eq!(grant.refresh_token(), Some("synthetic-siwc-refresh"));
        if !offline {
            assert_eq!(row.expires_at_ms(), Some(expires));
        }
    }
}

#[tokio::test]
async fn a_linked_read_does_not_hide_siwc_reauthentication() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut selected = account(&store);
    let target = Target::from(&selected);
    let binding = selected.operating.binding;
    let credential = selected.credential.as_mut().unwrap();
    credential.refresh = Some("synthetic-siwc-refresh".into());
    credential.expires_ms = Some(now_ms() - 1000);
    let excel = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    store.routes.push(AccountRouteGroup {
        account_ids: [&selected, &excel].map(|row| row.id.to_string()).into(),
        selected_account_id: target.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![selected, excel];
    let store = Arc::new(Mutex::new(store));
    let mut pool = Pool::new(store.clone()).unwrap().with_probe_reader(|row, _, _, kind| {
        assert_eq!(row.method, OAuthClientKind::ExcelBps);
        assert_eq!(kind, RefreshKind::Quota);
        Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
            br#"{"rate_limit":{"primary_window":{"used_percent":30,"limit_window_seconds":18000}}}"#, now_ms(),
        ))
    });
    pool.auth.refresh = Arc::new(FixtureRenewal {
        binding,
        response: Err(TokenRefreshFailure::new(
            TokenRefreshFailureKind::InvalidGrant,
            "invalid_grant",
        )),
        offline_first: false,
        calls: AtomicUsize::new(0),
    });
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let Err(error) = refresh::card(&workspace, target).await else {
        panic!("revoked grant accepted")
    };
    assert_eq!(error.status(), StatusCode::CONFLICT);
    let store = workspace.store.lock().unwrap();
    assert_eq!(store.accounts[0].state(now_ms()), "sign_in_required");
    assert!(store.accounts[0].operating.quota.updated_at_ms.is_none());
    assert!(store.accounts[1].operating.quota.has_reported_base_quota());
}

#[tokio::test]
async fn subscription_is_saved_separately_from_a_failed_native_quota_read() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let row = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    let target = Target::from(&row);
    let until = now_ms() + 86_400_000;
    store.accounts = vec![row];
    let store = Arc::new(Mutex::new(store));
    let mut pool = Pool::new(store.clone())
        .unwrap()
        .with_probe_reader(|_, _, _, kind| {
            assert_eq!(kind, RefreshKind::Quota);
            Probe::Quota(Err(QuotaRefreshFailure::new(
                error_codes::QUOTA_TRANSPORT,
                true,
            )))
        });
    pool.subscription_reader = Some(Box::new(move |method, token, _, _| {
        assert_eq!(
            (method, token),
            (OAuthClientKind::ExcelBps, "fixture-excel")
        );
        Ok(CodexSubscriptionRead {
            metadata: CodexSubscriptionMetadata {
                plan_type: Some("plus".into()),
                active_until_ms: Some(until),
                ..Default::default()
            },
            fallback_failure: None,
        })
    }));
    let workspace = Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    assert!(refresh::card(&workspace, target).await.is_err());
    let store = workspace.store.lock().unwrap();
    let row = &store.accounts[0];
    assert_eq!(row.operating.subscription.active_until_ms, Some(until));
    assert!(row.operating.quota.error.is_some());
    assert_eq!(row.operating.auth, AccountAuthState::Active);
}

#[tokio::test(start_paused = true)]
async fn linked_quota_keeps_siwc_waiting_until_a_scheduled_read_reports_recovery() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let selected = account(&store);
    let target = Target::from(&selected);
    let excel = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    store.routes.push(AccountRouteGroup {
        account_ids: [&selected, &excel].map(|row| row.id.to_string()).into(),
        selected_account_id: target.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![selected, excel];
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone()).unwrap().with_probe_reader(|row, _, token, kind| {
            if kind == RefreshKind::Models {
                assert_eq!(row.method, OAuthClientKind::Siwc);
                return Probe::Models(Ok(vec![MODEL.into()]));
            }
            assert_eq!(row.method, OAuthClientKind::ExcelBps);
            assert_eq!(token, "fixture-excel");
            assert_eq!(kind, RefreshKind::Quota);
            let first = row.operating.quota.updated_at_ms.is_none();
            let body = json!({"rate_limit": {
                "primary_window":{"used_percent":40,"limit_window_seconds":18000,"reset_after_seconds":1800},
                "secondary_window":{"used_percent":if first {100} else {20},"limit_window_seconds":604800,
                    "reset_after_seconds":if first {120} else {604000}}
            }});
            Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                body.to_string().as_bytes(), now_ms().saturating_sub(if first {1000} else {0}),
            ))
        }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    apply_membership(
        &workspace,
        MembershipChange {
            accounts: vec![target],
            in_pool: true,
        },
    )
    .unwrap_or_else(|_| panic!("admission failed"));
    let runtime = workspace.pool.runtime();
    let mut progress = workspace.pool.refresh.progress();
    tokio::time::timeout(INITIAL_REFRESH_TIMEOUT, async {
        loop {
            let inventory = {
                let store = workspace.store.lock().unwrap();
                super::super::inventory(&store, now_ms())
            };
            let row = &inventory["items"][0];
            let reader = &row["linked_quota_readers"][0];
            if !reader["quota"]["updatedAtMs"].is_null() {
                assert_eq!(row["method"], "siwc");
                assert_eq!(row["in_pool"], true);
                assert!(row["quota"]["primary"].is_null());
                assert_eq!(reader["method"], "excel_bps");
                assert_eq!(reader["quota"]["primary"]["availableBasisPoints"], 6000);
                assert_eq!(reader["quota"]["secondary"]["availableBasisPoints"], 0);
                break;
            }
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("the first linked quota read was not scheduled");
    let candidate = runtime.candidate_runtime_order().remove(0);
    assert!(candidate.linked_quota_wait && !candidate.available);
    let status = || {
        let store = workspace.store.lock().unwrap();
        let view = super::super::inventory_view(
            &store,
            now_ms(),
            &workspace.pool.member_statuses(),
            &Default::default(),
            |id| workspace.pool.auth.authority.renewing_generation(id),
        );
        assert!(view["items"][0].get("siwc_retry_at_ms").is_none());
        view["items"][0]["pool_status"].clone()
    };
    assert_eq!(status(), "waiting");
    tokio::time::advance(std::time::Duration::from_secs(100)).await;
    assert!(runtime.candidate_runtime_order()[0].linked_quota_wait);
    // A new provider observation, not the displayed countdown, reopens the route.
    tokio::time::advance(std::time::Duration::from_secs(40)).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while runtime.candidate_runtime_order()[0].linked_quota_wait {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("the linked reader did not verify the reset");
    assert!(Arc::ptr_eq(&runtime, &workspace.pool.runtime()));
    assert!(runtime.candidate_runtime_order()[0].available);
    assert_eq!(status(), "rotation");
    let store = workspace.store.lock().unwrap();
    assert!(store.is_selected(target.id));
    assert_eq!(
        store.accounts[1]
            .operating
            .quota
            .secondary
            .as_ref()
            .unwrap()
            .available_basis_points,
        Some(8000)
    );
    assert!(store.accounts[0].operating.quota.secondary.is_none());
}

#[tokio::test(start_paused = true)]
async fn manual_quota_joins_the_automatic_read_and_pause_stops_the_next_poll() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let reader = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    let target = Target::from(&reader);
    store.accounts = vec![reader];
    let store = Arc::new(Mutex::new(store));
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let probe_reads = reads.clone();
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone()).unwrap().with_probe_reader(move |_, _, _, kind| {
            assert_eq!(kind, RefreshKind::Quota);
            probe_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                br#"{"rate_limit":{"primary_window":{"used_percent":20,"limit_window_seconds":18000}}}"#, now_ms(),
            ))
        }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let guard = workspace.pool.auth.host.lock_account(target.id).await;
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    let mut progress = workspace.pool.refresh.progress();
    let revision = zenith_relay_core::scheduler::refresh::RefreshIdentity::new(
        target.revision.to_string(),
        0,
        0,
    );
    while !workspace
        .pool
        .refresh
        .in_flight(&revision, RefreshKind::Quota)
    {
        progress.changed().await.unwrap();
    }
    let mut manual = Box::pin(refresh::card(&workspace, target));
    assert!(futures_util::poll!(&mut manual).is_pending());
    drop(guard);
    assert!(manual.await.is_ok());
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 1);
    {
        let mut store = workspace.store.lock().unwrap();
        assert_eq!(
            store.accounts[0]
                .operating
                .quota
                .primary
                .as_ref()
                .unwrap()
                .available_basis_points,
            Some(8000)
        );
        let mut next = store.accounts.clone();
        next[0].operating.enabled = false;
        workspace
            .pool
            .commit(&mut store, next, &[target.id], false)
            .unwrap();
        reconcile_refresh(&workspace, &store);
    }
    tokio::time::advance(std::time::Duration::from_secs(1800)).await;
    for _ in 0..5 {
        tokio::task::yield_now().await
    }
    assert!(
        !workspace
            .pool
            .refresh
            .in_flight(&revision, RefreshKind::Quota)
    );
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn direct_excel_returns_to_rotation_only_after_a_verified_reset() {
    use std::time::Duration;
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://excel.example.test:8080",
    );
    row.operating.in_pool = true;
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone()).unwrap().with_probe_reader(|row, _, _, kind| {
            if kind == RefreshKind::Models { return Probe::Models(Ok(vec![MODEL.into()])); }
            assert_eq!(kind, RefreshKind::Quota);
            let first = row.operating.quota.updated_at_ms.is_none();
            let body = json!({"rate_limit": {
                "primary_window":{"used_percent": if first { 100 } else { 30 }, "limit_window_seconds":18000,
                    "reset_after_seconds": if first { 120 } else { 18000 }}
            }});
            Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                body.to_string().as_bytes(), now_ms().saturating_sub(if first { 1000 } else { 0 }),
            ))
        }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let runtime = workspace.pool.runtime();
    let mut progress = workspace.pool.refresh_progress();
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    tokio::time::timeout(INITIAL_REFRESH_TIMEOUT, async {
        while !runtime.candidate_runtime_order()[0].quota_wait {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("Excel exhaustion was not published");
    assert!(!runtime.candidate_runtime_order()[0].available);
    tokio::time::advance(Duration::from_secs(100)).await;
    assert!(runtime.candidate_runtime_order()[0].quota_wait);

    tokio::time::advance(Duration::from_secs(40)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !runtime.candidate_runtime_order()[0].available {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("Excel quota recovery did not reopen rotation");
    assert!(Arc::ptr_eq(&runtime, &workspace.pool.runtime()));
    let store = workspace.store.lock().unwrap();
    assert_eq!(
        store.accounts[0]
            .operating
            .quota
            .primary
            .as_ref()
            .unwrap()
            .available_basis_points,
        Some(7000)
    );
}

#[tokio::test]
async fn a_quota_read_clears_a_recorded_401_but_not_an_independent_runtime_block() {
    for live_block in [CandidateHealth::ReauthRequired, CandidateHealth::Checkpoint] {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = native_account(
            &store,
            OAuthClientKind::ExcelBps,
            "fixture-excel",
            "http://excel.example.test:8080",
        );
        row.operating.in_pool = true;
        row.operating.health = AccountHealthState::Degraded;
        row.operating.last_error = Some(error_codes::UPSTREAM_UNAUTHORIZED.into());
        let id = row.operating.binding.to_string();
        let target = Target::from(&row);
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let workspace = Arc::new(Workspace {
            pool: Pool::new(store.clone()).unwrap().with_probe_reader(|_, _, _, kind| {
                if kind == RefreshKind::Models { return Probe::Models(Ok(vec![MODEL.into()])); }
                assert_eq!(kind, RefreshKind::Quota);
                Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                    br#"{"rate_limit":{"primary_window":{"used_percent":20,"limit_window_seconds":18000}}}"#, now_ms(),
                ))
            }),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        });
        let runtime = workspace.pool.runtime();
        assert!(runtime.set_candidate_health(&id, live_block));
        assert!(!runtime.candidate_runtime_order()[0].available);
        assert!(refresh::card(&workspace, target).await.is_ok());
        assert!(
            workspace.store.lock().unwrap().accounts[0]
                .operating
                .last_error
                .is_none()
        );
        assert_eq!(
            runtime.candidate_runtime_order()[0].available,
            live_block == CandidateHealth::ReauthRequired
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_manual_read_honors_the_same_provider_retry_floor_as_automatic_refresh() {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use zenith_relay_core::providers::chatgpt::{ModelDiscoveryFailure, ModelDiscoveryFailureCode};

    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = account(&store);
    row.operating.in_pool = true;
    let target = Target::from(&row);
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let reads = Arc::new(AtomicUsize::new(0));
    let probe_reads = reads.clone();
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(move |_, _, _, kind| {
                assert_eq!(kind, RefreshKind::Models);
                let index = probe_reads.fetch_add(1, Ordering::Relaxed);
                Probe::Models(if index == 0 {
                    Err(ModelDiscoveryFailure {
                        code: ModelDiscoveryFailureCode::RateLimited,
                        retryable: true,
                        http_status: Some(429),
                        retry_after_ms: Some(600_000),
                    })
                } else {
                    Ok(vec![MODEL.into()])
                })
            }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    assert!(refresh::card(&workspace, target).await.is_err());
    let mut manual = Box::pin(refresh::card(&workspace, target));
    assert!(futures_util::poll!(&mut manual).is_pending());
    tokio::time::advance(Duration::from_secs(590)).await;
    assert!(futures_util::poll!(&mut manual).is_pending());
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    tokio::time::timeout(Duration::from_secs(20), manual)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn account_prices_saved_in_connections_survive_first_admission() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let row = account(&store);
    let target = Target::from(&row);
    let prices = json!({"models": { (MODEL): {"tiers": {
        "standard": {"0": {"input": 7_250_000}},
        "priority": {"128000": {"output": 12_000_000}}
    }}}});
    let mut command = json!({
        "action": "member_rules",
        "revision": target.revision, "rules_revision": row.operating.member_rules.revision,
        "changes": [], "draining": false, "sale_pricing": prices,
    });
    let AccountChange::MemberRules(input) = serde_json::from_str(&command.to_string()).unwrap()
    else {
        panic!("member rules command expected")
    };
    command["sale_pricing"]["models"][MODEL]["tiers"]["standard"] = json!({"bad": {"input": 0}});
    assert!(serde_json::from_str::<AccountChange>(&command.to_string()).is_err());
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(cached_models),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    member_rules::apply(&workspace, target.id, input).unwrap();
    {
        let store = workspace.store.lock().unwrap();
        let row = &store.accounts[0];
        assert!(!row.operating.in_pool);
        let editor = member_rules::view(&store, row, &catalog::metadata(&workspace.pool), None);
        let view = serde_json::to_value(editor).unwrap();
        assert_eq!(view["items"][0]["model"], MODEL);
        assert_eq!(view["sale_pricing"], prices);
    }
    assert!(!has_model(workspace.pool.router(), &workspace.pool.key).await);
    apply_membership(
        &workspace,
        MembershipChange {
            accounts: vec![target],
            in_pool: true,
        },
    )
    .unwrap();
    drop(workspace);
    let persisted = fixture_store(root.path());
    let row = &persisted.accounts[0];
    assert!(row.operating.in_pool);
    assert_eq!(
        serde_json::to_value(&row.operating.member_rules.sale_pricing).unwrap(),
        prices
    );
}

#[tokio::test]
async fn member_rules_persist_and_change_the_live_catalog_without_replacing_the_grant() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = account(&store);
    row.operating.in_pool = true;
    row.operating
        .member_rules
        .excluded_models
        .insert("missing-from-latest-catalog".into());
    let target = Target::from(&row);
    let binding = row.operating.binding;
    let original = row.operating.member_rules.revision;
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(cached_models),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let key = workspace.pool.key.clone();
    let router = workspace.pool.router();
    let runtime = workspace.pool.runtime();
    catalog::enable_fixture_model(&workspace, MODEL);
    assert!(has_model(router.clone(), &key).await);
    let save = |revision, model: Option<(&str, bool)>, draining, cost| {
        let changes: Vec<_> = model
            .into_iter()
            .map(|(model, allowed)| json!({ "model": model, "allowed": allowed }))
            .collect();
        let AccountChange::MemberRules(input) = serde_json::from_value(json!({
            "action": "member_rules", "revision": target.revision, "rules_revision": revision,
            "changes": changes, "draining": draining, "purchase_cost_micro_usd": cost,
        }))
        .unwrap() else {
            panic!("member rules command expected")
        };
        member_rules::apply(&workspace, target.id, input)
    };
    let snapshot = |workspace: &Workspace| {
        let store = workspace.store.lock().unwrap();
        serde_json::to_value(member_rules::view(
            &store,
            &store.accounts[0],
            &catalog::metadata(&workspace.pool),
            None,
        ))
        .unwrap()
    };
    assert!(save(original, Some(("unknown-model", false)), false, None).is_err());
    assert!(save(original, None, false, Some(u64::MAX)).is_err());
    assert_eq!(snapshot(&workspace)["rules_revision"], json!(original));

    assert!(save(original, Some((MODEL, false)), false, Some(12_500_000)).is_ok());
    assert!(!has_model(router.clone(), &key).await);
    assert!(Arc::ptr_eq(&runtime, &workspace.pool.runtime()));
    assert!(save(original, Some((MODEL, true)), false, None).is_err());
    let edited = snapshot(&workspace);
    assert_eq!(
        edited["items"],
        json!([{ "model": MODEL, "publisher": null, "allowed": false }])
    );
    assert_eq!(edited["purchase_cost_micro_usd"], 12_500_000);

    let revision = serde_json::from_value(edited["rules_revision"].clone()).unwrap();
    apply_membership(
        &workspace,
        MembershipChange {
            accounts: vec![target],
            in_pool: false,
        },
    )
    .unwrap();
    apply_membership(
        &workspace,
        MembershipChange {
            accounts: vec![target],
            in_pool: true,
        },
    )
    .unwrap();
    assert!(save(revision, None, false, None).is_err());
    let revision = serde_json::from_value(snapshot(&workspace)["rules_revision"].clone()).unwrap();
    assert!(save(revision, Some((MODEL, true)), false, Some(12_500_000)).is_ok());
    assert!(has_model(workspace.pool.router(), &key).await);
    let revision = serde_json::from_value(snapshot(&workspace)["rules_revision"].clone()).unwrap();
    assert!(save(revision, None, true, Some(12_500_000)).is_ok());
    assert!(!has_model(router, &key).await);
    drop(runtime);
    drop(workspace);

    let persisted = fixture_store(root.path());
    let row = &persisted.accounts[0];
    assert_eq!(row.operating.binding, binding);
    assert_eq!(row.operating.revision, target.revision);
    assert!(row.operating.in_pool && row.operating.enabled && row.operating.member_rules.draining);
    assert_eq!(
        row.operating.member_rules.excluded_models,
        BTreeSet::from(["missing-from-latest-catalog".into()])
    );
    assert_eq!(
        row.operating.member_rules.purchase_cost_micro_usd,
        Some(12_500_000)
    );
    let reopened = Pool::new(Arc::new(Mutex::new(persisted))).unwrap();
    assert!(!has_model(reopened.router(), &key).await);
}

#[tokio::test]
async fn proxy_settings_keep_the_exact_route_or_fail_without_falling_back() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let row = account(&store);
    let original = Target::from(&row);
    store.accounts.push(row);
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(cached_models),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    assert!(
        change_proxy(&workspace, original, ProxyChoice::Automatic)
            .await
            .is_err()
    );
    let synthetic = "http://fixture-user:fixture-pass@proxy.example.test:8080/";
    assert!(
        change_proxy(
            &workspace,
            original,
            ProxyChoice::DirectOrCustom(Some(Secret(synthetic.into())))
        )
        .await
        .is_ok()
    );
    let target = {
        let store = workspace.store.lock().unwrap();
        let row = &store.accounts[0];
        let view = super::super::inventory(&store, now_ms());
        assert_eq!(
            view["items"][0]["proxy_endpoint"],
            "http://proxy.example.test:8080"
        );
        assert!(!view.to_string().contains("fixture-pass"));
        assert!(row.operating.models.is_none());
        Target::from(row)
    };
    assert!(
        change_proxy(&workspace, original, ProxyChoice::DirectOrCustom(None))
            .await
            .is_err()
    );
    assert!(
        change_proxy(&workspace, target, ProxyChoice::Stored(Uuid::new_v4()))
            .await
            .is_err()
    );
    assert!(
        change_proxy(&workspace, target, ProxyChoice::Automatic)
            .await
            .is_ok()
    );
    assert_eq!(
        workspace.store.lock().unwrap().accounts[0]
            .operating
            .proxy
            .as_ref()
            .unwrap()
            .0,
        synthetic
    );
    assert!(
        change_proxy(&workspace, target, ProxyChoice::DirectOrCustom(None))
            .await
            .is_ok()
    );
    assert!(
        workspace.store.lock().unwrap().accounts[0]
            .operating
            .proxy
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn admission_verification_waits_for_the_active_account_probe() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = fixture_store(temp.path());
    let mut ready = account(&store);
    ready.operating.models = Some(Vec::new());
    let target = Target::from(&ready);
    store.accounts.push(ready);
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(|account, _, _, kind| {
                assert_eq!(kind, RefreshKind::Models);
                assert_eq!(account.method, OAuthClientKind::Siwc);
                Probe::Models(Ok(vec![MODEL.into()]))
            }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let active_probe = workspace.pool.auth.host.lock_account(target.id).await;
    let mut progress = workspace.pool.refresh_progress();
    let revision = refresh::identity(target.revision);
    apply_membership(
        &workspace,
        MembershipChange {
            accounts: vec![target],
            in_pool: true,
        },
    )
    .unwrap_or_else(|_| panic!("admission failed"));
    // A single yield can leave the first read waiting for its startup
    // offset rather than the account lock this test is meant to exercise.
    tokio::time::timeout(INITIAL_REFRESH_TIMEOUT, async {
        while !workspace
            .pool
            .refresh
            .in_flight(&revision, RefreshKind::Models)
        {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("admission verification did not start");
    let no_models = || {
        catalog::snapshot(&workspace).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    };
    assert!(no_models());
    assert!(!has_model(workspace.pool.router(), &workspace.pool.key).await);
    drop(active_probe);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while no_models() {
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("admission verification did not resume");
    assert!(!has_model(workspace.pool.router(), &workspace.pool.key).await);
    catalog::enable_fixture_model(&workspace, MODEL);
    assert!(has_model(workspace.pool.router(), &workspace.pool.key).await);
}

fn cached_models(row: &Account, _: &StoredCodexCredentials, _: &str, kind: RefreshKind) -> Probe {
    assert_eq!(kind, RefreshKind::Models);
    Probe::Models(Ok(row.operating.models.clone().unwrap_or_default()))
}

#[tokio::test]
async fn membership_survives_restart_and_stale_routes_cannot_serve() {
    let temp = tempfile::tempdir().unwrap();
    let web = temp.path().join("web");
    let private = temp.path().join("private");
    std::fs::create_dir(&web).unwrap();
    std::fs::create_dir(&private).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut store = Store::open(ORIGIN, &private, &web).unwrap();
    let ready = account(&store);
    let mut signed_out = account(&store);
    signed_out.credential = None;
    signed_out.operating.invalidate_observations();
    let target = Target {
        id: ready.id,
        revision: ready.operating.revision,
    };
    let missing_grant = Target {
        id: signed_out.id,
        revision: signed_out.operating.revision,
    };
    store.accounts = vec![ready, signed_out];
    store.save(&store.accounts).unwrap();
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(cached_models),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let key = workspace.pool.key.clone();
    assert_eq!(
        call(workspace.pool.router(), "/v1/models", None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert!(!has_model(workspace.pool.router(), &key).await);
    assert!(
        apply_membership(
            &workspace,
            MembershipChange {
                accounts: vec![target, missing_grant],
                in_pool: true,
            }
        )
        .is_err()
    );
    assert!(
        !workspace.store.lock().unwrap().accounts[0]
            .operating
            .in_pool
    );
    apply_membership(
        &workspace,
        MembershipChange {
            accounts: vec![target],
            in_pool: true,
        },
    )
    .unwrap_or_else(|_| panic!("admission failed"));
    catalog::enable_fixture_model(&workspace, MODEL);
    let original = workspace.pool.router();
    assert!(has_model(original.clone(), &key).await);

    {
        let mut store = workspace.store.lock().unwrap();
        let mut next = store.accounts.clone();
        next[0].operating.enabled = false;
        assert!(
            workspace
                .pool
                .commit(&mut store, next, &[target.id], false)
                .is_ok()
        );
    }
    assert!(!has_model(original.clone(), &key).await);
    {
        let mut store = workspace.store.lock().unwrap();
        let mut next = store.accounts.clone();
        next[0].operating.enabled = true;
        next[0].operating.invalidate_observations();
        next[0].operating.models = Some(vec![MODEL.into()]);
        next[0].operating.health = AccountHealthState::Healthy;
        assert!(
            workspace
                .pool
                .commit(&mut store, next, &[target.id], true)
                .is_ok()
        );
    }
    assert!(!has_model(original, &key).await);
    assert!(has_model(workspace.pool.router(), &key).await);
    let (status, response) = call(
        workspace.pool.router(),
        "/v1/responses",
        Some(&key),
        Some(json!({
            "model": MODEL, "input": "fixture", "previous_response_id": "resp_other_grant",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        response["error"]["code"],
        "response_continuation_unavailable"
    );
    assert!(
        apply_membership(
            &workspace,
            MembershipChange {
                accounts: vec![target],
                in_pool: false
            }
        )
        .is_err()
    );
    drop(workspace);

    let store = Arc::new(Mutex::new(Store::open(ORIGIN, &private, &web).unwrap()));
    let reopened = Pool::new(store.clone()).unwrap();
    assert!(has_model(reopened.router(), &key).await);
    let mut store = store.lock().unwrap();
    let revision = store.trash_revision(target.id).unwrap();
    assert!(
        store
            .change_disposition(target.id, Disposition::Trash { revision }, now_ms())
            .is_ok()
    );
    assert!(!store.accounts[0].operating.in_pool);
}
