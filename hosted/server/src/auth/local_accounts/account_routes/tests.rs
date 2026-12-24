use super::*;
use crate::auth::local_accounts::{
    inventory, now_ms,
    store::{
        Credential, Disposition, LoginNotesPatch, Operating, Secret, fixed_client_identity,
        fixture_store,
    },
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use std::sync::Mutex;
use zenith_relay_core::{
    accounts::AccountAuthState, providers::chatgpt::SiwcRegistration, scheduler::account_member_key,
};

fn account(store: &Store, method: OAuthClientKind, workspace: &str, email: &str) -> Account {
    connection(store, method, workspace, workspace, email)
}

fn connection(
    store: &Store,
    method: OAuthClientKind,
    slot: &str,
    workspace: &str,
    email: &str,
) -> Account {
    let now = now_ms();
    let registration = (method == OAuthClientKind::Siwc).then(|| SiwcRegistration {
        client_id: format!("oaiapp_fixture_{slot}"),
        host_id: store.host_id.clone(),
        issuer: "https://auth.openai.com".into(),
        subject: "fixture-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    });
    let claims = json!({
        "iss": "https://auth.openai.com",
        "email": email,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": workspace, "chatgpt_user_id": "fixture-user",
        },
    });
    Account {
        id: Uuid::new_v4(),
        identity: registration.as_ref().map_or_else(
            || fixed_client_identity(method, Some(workspace), Some("fixture-user"), None).unwrap(),
            SiwcRegistration::identity_key,
        ),
        label: "e***@e***.test".into(),
        method,
        plan: Some("plus".into()),
        registration,
        credential: Some(Credential {
            access: format!("fixture-access-{slot}"),
            refresh: None,
            id: Some(format!(
                "e30.{}.fixture",
                URL_SAFE_NO_PAD.encode(claims.to_string())
            )),
            expires_ms: Some(now + 60_000),
        }),
        note: String::new(),
        imported_proxy_endpoint: None,
        login_notes: Default::default(),
        created_ms: now,
        authorized_ms: Some(now),
        trash: None,
        operating: Operating {
            auth: AccountAuthState::Active,
            ..Default::default()
        },
    }
}

const EXCEL: OAuthClientKind = OAuthClientKind::ExcelBps;
const SIWC: OAuthClientKind = OAuthClientKind::Siwc;
const EMAIL: &str = "fixture@example.test";

#[test]
fn inventory_masks_email_and_reveal_uses_only_the_selected_saved_sign_in() {
    use super::super::{selected_identities, store::Trash};

    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut excel = account(&store, EXCEL, "excel", "inactive@example.test");
    excel.label = EMAIL.into();
    let mut siwc = account(&store, SIWC, "siwc", EMAIL);
    siwc.registration.as_mut().unwrap().scopes = vec!["openid".into(), "email".into()];
    let raw = siwc.credential.as_mut().unwrap();
    raw.access.clear();
    raw.expires_ms = None;
    let notes: LoginNotesPatch = serde_json::from_value(json!({
        "email": "notes@example.test", "password": "synthetic-notes-password",
    }))
    .unwrap();
    siwc.login_notes.apply(&notes).unwrap();

    let mut alias = account(&store, EXCEL, "fixture-workspace-id", "");
    alias.label = "Work Plus".into();
    let mut trashed = account(&store, EXCEL, "trash", "trash@example.test");
    trashed.label = "trash@example.test".into();
    trashed.trash = Some(Trash {
        id: Uuid::new_v4(),
        at_ms: now_ms(),
    });
    let mut pending = account(&store, EXCEL, "pending", "pending@example.test");
    pending.authorized_ms = None;
    pending.credential = None;

    let requested = [excel.id, siwc.id, alias.id, trashed.id, pending.id]
        .into_iter()
        .collect();
    let (selected_id, revision, alias_id, alias_revision) = (
        siwc.id,
        siwc.operating.revision,
        alias.id,
        alias.operating.revision,
    );
    store.routes.push(AccountRouteGroup {
        account_ids: vec![excel.id.to_string(), siwc.id.to_string()],
        selected_account_id: siwc.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![excel, siwc, alias, trashed, pending];

    let view = inventory(&store, now_ms());
    assert_eq!(view["items"][0]["label"], "f***@e***.test");
    assert_eq!(view["items"][0]["identity_available"], true);
    assert_eq!(view["items"][1]["label"], "Work Plus");
    assert_eq!(view["items"][2]["identity_available"], false);
    assert_eq!(view["trashed"][0]["label"], "t***@e***.test");
    assert!(!view.to_string().contains(EMAIL));

    assert_eq!(
        json!(selected_identities(&store, &requested)),
        json!([
            { "id": selected_id, "revision": revision, "identity": EMAIL },
            { "id": alias_id, "revision": alias_revision, "identity": "fixture-workspace-id" }
        ])
    );
}

#[tokio::test]
async fn existing_confirmed_methods_switch_one_card_and_preserve_their_grants() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut excel = account(&store, EXCEL, "excel", EMAIL);
    let mut siwc = connection(&store, SIWC, "siwc", "excel", EMAIL);
    let note: LoginNotesPatch =
        serde_json::from_value(json!({"email": "private@example.test"})).unwrap();
    excel.login_notes.apply(&note).unwrap();
    excel.operating.proxy = Some(Secret("http://excel-proxy.example.test:8080".into()));
    // Use observed synthetic models so neither route needs a network probe.
    excel.operating.models = Some(vec!["gpt-local-fixture".into()]);
    excel.operating.quota.updated_at_ms = Some(now_ms());
    siwc.operating.models = excel.operating.models.clone();
    excel.operating.in_pool = true;
    excel.operating.enabled = false;
    siwc.operating.in_pool = true;
    siwc.operating.proxy = Some(Secret("http://siwc-proxy.example.test:8080".into()));
    let (excel_id, siwc_id) = (excel.id, siwc.id);
    let siwc_key = account_member_key(&siwc.operating.binding.to_string());
    let before = excel.operating.revision;
    store.accounts = vec![excel, siwc];
    store.save(&store.accounts).unwrap();
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: pool::Pool::new(store.clone()).unwrap(),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let old_runtime = workspace.pool.runtime();
    let request = |method| Select {
        revision: before,
        method,
        rules_revision: None,
        operation_id: None,
    };
    assert!(apply_selection(&workspace, excel_id, request(SIWC)).is_ok());
    assert!(apply_selection(&workspace, excel_id, request(EXCEL)).is_err());
    assert!(old_runtime.candidate_runtime_order().is_empty());
    let candidates = workspace.pool.runtime().candidate_runtime_order();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].member_key, siwc_key);
    {
        let store = workspace.store.lock().unwrap();
        let view = inventory(&store, now_ms());
        let items = view["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        let card = &items[0];
        assert_eq!(card["card_id"], json!(excel_id));
        assert_eq!(card["id"], json!(siwc_id));
        assert_eq!(card["method"], "siwc");
        assert_eq!(card["methods"], json!(["excel_bps", "siwc"]));
        assert_eq!(card["in_pool"], true);
        assert_eq!(card["enabled"], false);
        assert_eq!(
            card["proxy_endpoint"],
            "http://siwc-proxy.example.test:8080"
        );
        assert!(!view.to_string().contains("private@example.test"));
        assert_eq!(store.notes_id(siwc_id), excel_id);
        assert!(!store.accounts[0].operating.in_pool);
        assert_eq!(
            store.accounts[0].proxy_endpoint().unwrap(),
            "http://excel-proxy.example.test:8080"
        );
        assert_eq!(
            store.accounts[0].credential.as_ref().unwrap().access,
            "fixture-access-excel"
        );
        assert_eq!(
            store.accounts[1].credential.as_ref().unwrap().access,
            "fixture-access-siwc"
        );
    }
    drop(old_runtime);
    drop(workspace);

    let mut store = fixture_store(root.path());
    assert!(store.is_selected(siwc_id));
    assert!(!store.is_selected(excel_id));
    let view = inventory(&store, now_ms());
    assert_eq!(view["items"][0]["id"], json!(siwc_id));
    let revision = store.trash_revision(siwc_id).unwrap();
    assert_eq!(view["items"][0]["trash_revision"], json!(revision));
    let selected_revision = store.accounts[1].operating.revision;
    // A newer grant on a linked method fences the entire card, not just the selected row.
    store.accounts[0].operating.invalidate_observations();
    assert_eq!(store.accounts[1].operating.revision, selected_revision);
    assert!(matches!(
        store.change_disposition(siwc_id, Disposition::Trash { revision }, now_ms()),
        Err(super::super::store::DispositionError::Changed)
    ));
    assert!(store.accounts.iter().all(|account| account.trash.is_none()));
    assert_eq!(store.removal_epoch, 0);
    // A previously confirmed method can still be selected if it now needs sign-in.
    store.accounts[0].credential = None;
    assert!(
        selection(&store, &store.accounts[1], EXCEL)
            .unwrap()
            .is_some()
    );
    let revision = store.trash_revision(siwc_id).unwrap();
    store
        .change_disposition(siwc_id, Disposition::Trash { revision }, now_ms())
        .unwrap();
    let view = inventory(&store, now_ms());
    assert_eq!(view["items"], json!([]));
    assert_eq!(view["trashed"].as_array().unwrap().len(), 1);
    let trash_id = store.accounts[1].trash.unwrap().id;
    assert_eq!(store.accounts[0].trash.unwrap().id, trash_id);
    store
        .change_disposition(siwc_id, Disposition::Restore { trash_id }, now_ms())
        .unwrap();
    assert_eq!(
        inventory(&store, now_ms())["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn selecting_siwc_requeues_an_unobserved_native_reader_on_its_new_revision() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let excel = account(&store, EXCEL, "excel", EMAIL);
    let siwc = connection(&store, SIWC, "siwc", "excel", EMAIL);
    let mut unrelated = account(
        &store,
        OAuthClientKind::Codex,
        "unrelated",
        "other@example.test",
    );
    unrelated.operating.enabled = false;
    let (excel_id, siwc_id, revision) = (excel.id, siwc.id, excel.operating.revision);
    store.accounts = vec![excel, siwc];
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: pool::Pool::new(store.clone()).unwrap().with_probe_reader(|account, credential, token, kind| {
            assert_eq!(account.method, EXCEL);
            assert_eq!(credential.provider_account_id(), Some("excel"));
            assert_eq!(token, "fixture-access-excel");
            assert_eq!(kind, zenith_relay_core::scheduler::refresh::RefreshKind::Quota);
            pool::Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                br#"{"rate_limit":{"secondary_window":{"used_percent":100,"limit_window_seconds":604800}}}"#, now_ms(),
            ))
        }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    {
        let mut store = workspace.store.lock().unwrap();
        // The initial task is queued on the revision before the route edit.
        pool::reconcile_refresh(&workspace, &store);
        store.accounts.push(unrelated);
    }
    assert!(
        apply_selection(
            &workspace,
            excel_id,
            Select {
                revision,
                method: SIWC,
                rules_revision: None,
                operation_id: None,
            }
        )
        .is_ok()
    );
    let mut progress = workspace.pool.refresh_progress();
    tokio::time::timeout(pool::INITIAL_REFRESH_TIMEOUT, async {
        loop {
            let observed = workspace
                .store
                .lock()
                .unwrap()
                .active_account(excel_id)
                .is_some_and(|row| row.operating.quota.has_reported_base_quota());
            if observed {
                break;
            }
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("initial quota tasks must finish");

    let mut store = workspace.store.lock().unwrap();
    let excel = store.active_account(excel_id).unwrap();
    assert_ne!(excel.operating.revision, revision);
    assert!(excel.operating.quota.has_reported_base_quota());
    let view = inventory(&store, now_ms());
    let card = &view["items"][0];
    assert_eq!(card["id"], json!(siwc_id));
    assert!(card["quota"]["updatedAtMs"].is_null());
    let readers = card["linked_quota_readers"].as_array().unwrap();
    assert_eq!(readers.len(), 1);
    assert_eq!(readers[0]["method"], "excel_bps");
    assert!(
        readers[0]["quota"]
            .to_string()
            .contains("\"availableBasisPoints\":0")
    );
    assert!(!view.to_string().contains("fixture-access"));
    store.accounts[0].credential.as_mut().unwrap().expires_ms = Some(now_ms() - 1);
    assert!(inventory(&store, now_ms())["items"][0]["linked_quota_readers"].is_null());
}

#[test]
fn identical_labels_unverified_imports_and_ambiguous_grants_are_not_joined() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let excel = account(&store, EXCEL, "excel", EMAIL);
    let different = account(&store, SIWC, "different", "different@example.test");
    let mut reference = account(&store, SIWC, "reference", EMAIL);
    reference.authorized_ms = None;
    reference.credential = None;
    let selected = excel.id;
    let wrong_id = different.id;
    store.accounts = vec![excel, different, reference];
    assert!(
        selection(&store, &store.accounts[0], SIWC)
            .unwrap()
            .is_none()
    );
    let mut accounts = store.accounts.clone();
    assert!(link_signed_in(&store, &mut accounts, selected, wrong_id, None).is_none());
    assert_eq!(
        inventory(&store, now_ms())["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    for registration in ["first", "second"] {
        let row = connection(&store, SIWC, registration, "excel", EMAIL);
        store.accounts.push(row);
    }
    assert!(selection(&store, &store.accounts[0], SIWC).is_err());
}

#[test]
fn first_confirmation_does_not_guess_when_either_method_has_multiple_matches() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let excel = account(&store, EXCEL, "excel", EMAIL);
    let other_excel = connection(&store, EXCEL, "duplicate", "siwc", EMAIL);
    let siwc = account(&store, SIWC, "siwc", EMAIL);
    let siwc_id = siwc.id;
    let mut pending = siwc.clone();
    pending.credential = None;
    pending.authorized_ms = None;
    store.accounts = vec![excel.clone(), pending];
    let now = now_ms();
    assert!(reconcile_first_sign_in(&store, &store.accounts, siwc_id, now).is_none());

    let mut confirmed = vec![account(&store, EXCEL, "siwc", EMAIL), siwc, other_excel];
    assert!(reconcile_first_sign_in(&store, &confirmed, siwc_id, now).is_none());
    confirmed.pop();
    confirmed[0] = excel;
    assert!(propose_first_link(&store, &confirmed, siwc_id, now).is_none());
    assert!(
        selection(&store, &store.accounts[0], SIWC)
            .unwrap()
            .is_none()
    );
    assert!(link_signed_in(&store, &mut confirmed, store.accounts[0].id, siwc_id, None).is_none());
    assert!(reconcile_first_sign_in(&store, &confirmed, siwc_id, now).is_none());
    confirmed[0] = account(&store, EXCEL, "siwc", EMAIL);
    assert!(reconcile_first_sign_in(&store, &confirmed, siwc_id, now).is_some());
    confirmed.push(connection(
        &store,
        SIWC,
        "other-registration",
        "siwc",
        EMAIL,
    ));
    assert!(reconcile_first_sign_in(&store, &confirmed, siwc_id, now).is_none());
}

#[test]
fn automatic_link_requires_the_common_issuer_and_ids_not_just_a_unique_login() {
    let root = tempfile::tempdir().unwrap();
    let store = fixture_store(root.path());
    let excel = account(&store, EXCEL, "shared", EMAIL);
    for claims in [
        json!({"email":EMAIL}),
        json!({"email":EMAIL, "iss":"https://auth.openai.com"}),
        json!({"email":EMAIL,
            "https://api.openai.com/auth":{"chatgpt_account_id":"shared","chatgpt_user_id":"fixture-user"}}),
        json!({"email":EMAIL, "iss":"https://other.example.test",
            "https://api.openai.com/auth":{"chatgpt_account_id":"shared","chatgpt_user_id":"fixture-user"}}),
        json!({"email":EMAIL, "iss":"https://auth.openai.com",
            "https://api.openai.com/auth":{"chatgpt_account_id":"shared","chatgpt_user_id":"other"}}),
    ] {
        let mut siwc = account(&store, SIWC, "scoped", EMAIL);
        siwc.credential.as_mut().unwrap().id = Some(format!(
            "e30.{}.fixture",
            URL_SAFE_NO_PAD.encode(claims.to_string())
        ));
        let id = siwc.id;
        let confirmed = [excel.clone(), siwc];
        assert!(propose_first_link(&store, &confirmed, id, now_ms()).is_none());
        assert!(reconcile_first_sign_in(&store, &confirmed, id, now_ms()).is_none());
    }
}

#[test]
fn targeted_attachment_reuses_the_saved_import_and_its_route() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut siwc = connection(&store, SIWC, "siwc", "excel", EMAIL);
    siwc.operating.proxy = Some(Secret("http://bound.example.test:8080".into()));
    let excel = account(&store, EXCEL, "excel", EMAIL);
    let (siwc_id, excel_id) = (siwc.id, excel.id);
    store.accounts = vec![siwc, excel];
    let mut next = store.accounts.clone();
    store.accounts[1].credential = None;
    store.accounts[1].authorized_ms = None;
    // A login through the selected card's proxy cannot replace a grant
    // already bound to a different proxy.
    assert!(link_signed_in(&store, &mut next, siwc_id, excel_id, None).is_none());
    next[1].operating.proxy = store.accounts[0].operating.proxy.clone();
    store.accounts[1].operating.proxy = next[1].operating.proxy.clone();
    let group = link_signed_in(&store, &mut next, siwc_id, excel_id, None).unwrap();
    assert_eq!(
        group.account_ids,
        vec![siwc_id.to_string(), excel_id.to_string()]
    );
    assert_eq!(group.selected_account_id, excel_id.to_string());
    assert_eq!(next.len(), 2);
}
