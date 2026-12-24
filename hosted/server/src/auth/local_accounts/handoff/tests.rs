use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::sync::Mutex;
use zenith_relay_core::{
    PoolMemberKind, PoolRoutingMember,
    accounts::{AccountAuthState, AccountHealthState, AccountLoginNotes},
    pricing::AccountSalePricing,
    providers::chatgpt::{
        OAuthClientKind, SiwcRegistration, connector::credentials::StoredCodexCredentials,
    },
    quota::{AccountQuotaLimits, AccountQuotaWindow, QuotaSnapshot, Subscription},
};

fn workspace(root: &std::path::Path) -> Arc<Workspace> {
    let store = Arc::new(Mutex::new(store::fixture_store(root)));
    Arc::new(Workspace {
        pool: pool::Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(|row, _, _, kind| {
                if kind == zenith_relay_core::scheduler::refresh::RefreshKind::Models {
                    pool::Probe::Models(Ok(row.operating.models.clone().unwrap_or_default()))
                } else {
                    pool::Probe::quota(zenith_relay_core::providers::chatgpt::parse_codex_usage(
                        br#"{"plan_type":"plus"}"#,
                        super::super::now_ms(),
                    ))
                }
            }),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    })
}

fn row(kind: OAuthClientKind, subject: &str, in_pool: bool) -> handoff::Account {
    fixture_row(kind, subject, in_pool, true)
}

fn fixture_row(
    kind: OAuthClientKind,
    subject: &str,
    in_pool: bool,
    shared_ids: bool,
) -> handoff::Account {
    let id = Uuid::new_v4();
    let now = super::super::now_ms();
    let registration = (kind == OAuthClientKind::Siwc).then(|| SiwcRegistration {
        client_id: "oaiapp_source_fixture".into(),
        host_id: format!("urn:uuid:{}", Uuid::new_v4()),
        issuer: "https://auth.openai.com".into(),
        subject: subject.into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: Some(now + 30_000),
        requires_reauthentication: false,
    });
    let mut claims =
        serde_json::json!({"email":"fixture@example.test","iss":"https://auth.openai.com"});
    if shared_ids {
        claims["https://api.openai.com/auth"] = serde_json::json!({
            "chatgpt_account_id": subject, "chatgpt_user_id": subject,
        });
    }
    let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
    let grant = StoredCodexCredentials::new(
        &handoff::desktop_id(id),
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        Some(format!("e30.{claims}.fixture")),
        Some(now + 3_600_000),
        now,
        17,
        Some("fixture@example.test".into()),
        Some(
            registration
                .as_ref()
                .map_or_else(|| subject.into(), SiwcRegistration::identity_key),
        ),
        Some(subject.into()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(kind)
    .with_siwc_registration(registration)
    .unwrap()
    .replace_login_notes(AccountLoginNotes {
        email: Some("notes@example.test"),
        email_link: None,
        phone: Some("+15555550100"),
        password: Some("synthetic-password"),
        totp_secret: Some("GEZDGNBVGY3TQOJQ"),
    })
    .unwrap();
    let mut row = handoff::Account {
        id,
        label: subject.into(),
        credential: ProtectedText::new(grant.to_secret_json().unwrap()),
        proxy: Some(ProtectedText::new(
            "http://fixture-user:fixture-pass@proxy.example.test:8080".into(),
        )),
        note: Some(ProtectedText::new("Synthetic note".into())),
        imported_proxy_endpoint: Some("http://proxy.example.test:8080".into()),
        created_at_ms: now,
        authorized_at_ms: now,
        enabled: true,
        in_pool,
        draining: false,
        auth: AccountAuthState::Active,
        health: AccountHealthState::Healthy,
        last_error: None,
        models: Some(vec!["gpt-5".into()]),
        allowed_models: vec!["gpt-5".into()],
        excluded_models: vec!["gpt-5-mini".into()],
        purchase_cost_micro_usd: Some(123_456),
        sale_pricing: AccountSalePricing {
            discount_bps: Some(1100),
            ..Default::default()
        },
        quota: QuotaSnapshot::default(),
        quota_limits: AccountQuotaLimits::default(),
        subscription: Subscription::default(),
        desktop: None,
    };
    row.quota_limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 9_000)
        .unwrap();
    row
}

fn seat(id: Uuid) -> PoolRoutingMember {
    PoolRoutingMember {
        kind: PoolMemberKind::Account,
        id: id.to_string(),
        weight: 3,
        max_concurrency: 2,
        requests_per_minute: 0,
    }
}

fn single(row: handoff::Account) -> Batch {
    let rotation = if row.in_pool {
        vec![seat(row.id)]
    } else {
        vec![]
    };
    Batch {
        accounts: vec![row],
        routes: vec![],
        rotation,
    }
}

fn linked() -> Batch {
    linked_pair(true)
}

fn linked_pair(shared_ids: bool) -> Batch {
    let codex = row(OAuthClientKind::Codex, "synthetic-linked", false);
    let siwc = fixture_row(OAuthClientKind::Siwc, "synthetic-linked", true, shared_ids);
    let anchor = codex.id.to_string();
    Batch {
        routes: vec![AccountRouteGroup {
            account_ids: vec![anchor.clone(), siwc.id.to_string()],
            selected_account_id: siwc.id.to_string(),
            notes_account_id: Some(anchor),
        }],
        rotation: vec![seat(codex.id)],
        accounts: vec![codex, siwc],
    }
}

fn exchange(workspace: &Arc<Workspace>, operation: Uuid, action: Action) -> Reply {
    apply(
        workspace,
        &mut workspace.store.lock().unwrap(),
        operation,
        action,
    )
    .unwrap_or_else(|error| panic!("move failed: {}", error.into_response().status()))
}

fn select(workspace: &Workspace, id: Uuid) -> Action {
    Action::Prepare {
        selection: vec![Selection {
            id,
            revision: workspace.store.lock().unwrap().trash_revision(id).unwrap(),
        }],
    }
}

#[tokio::test]
async fn a_legacy_parked_selection_can_be_retried_or_cancelled_but_not_created_by_email() {
    let root = tempfile::tempdir().unwrap();
    let server = workspace(root.path());
    let batch = linked_pair(false);
    let id = Uuid::new_v4();
    let selected = batch.accounts[1].id;
    let selection = vec![Selection {
        id: selected,
        revision: Uuid::new_v4(),
    }];
    assert!(matches!(
        exchange(&server, Uuid::new_v4(), Action::Receive { batch: batch.clone() }),
        Reply::Rejected { code } if code == handoff::CONFLICT
    ));
    {
        let mut store = server.store.lock().unwrap();
        let parked = Parked {
            operation: id,
            fingerprint: handoff::fingerprint(&selection).unwrap(),
            batch_fingerprint: None,
            selection: selection.clone(),
            rows: batch
                .accounts
                .iter()
                .map(|row| from_wire(row).unwrap())
                .collect(),
            routes: batch.routes.clone(),
            original_rotation: PoolRoutingPolicy::default(),
        };
        store.moves.parked = Some(parked);
        store.save(&store.accounts).unwrap();
    }
    drop(server);
    let server = workspace(root.path());
    let prepare = || Action::Prepare {
        selection: selection.clone(),
    };
    {
        let mut store = server.store.lock().unwrap();
        assert!(apply(&server, &mut store, Uuid::new_v4(), prepare()).is_err());
        store.moves.parked.as_mut().unwrap().batch_fingerprint = Some([0; 32]);
        assert!(apply(&server, &mut store, id, prepare()).is_err());
        store.moves.parked.as_mut().unwrap().batch_fingerprint = None;
    }
    let Reply::Parked { batch: returned } = exchange(&server, id, prepare()) else {
        panic!("existing protected reservation must remain recoverable")
    };
    assert_eq!(returned.validate(), Err(handoff::CONFLICT));
    assert_eq!(returned.routes, batch.routes);
    assert!(matches!(
        exchange(&server, id, Action::Cancel),
        Reply::Rejected { .. }
    ));
    let store = server.store.lock().unwrap();
    assert_eq!(store.accounts.len(), 2);
    assert_eq!(store.routes, batch.routes);
    assert!(store.moves.parked.is_none());
}

#[tokio::test]
async fn durable_receipts_and_escrow_survive_restarts_without_recreating_moved_accounts() {
    let root = tempfile::tempdir().unwrap();
    let server = workspace(root.path());
    let host = server.store.lock().unwrap().host_id.clone();
    let incoming = Uuid::new_v4();
    let outgoing = Uuid::new_v4();
    let batch = linked();
    let selected = batch.accounts[1].id;
    assert!(matches!(
        exchange(
            &server,
            incoming,
            Action::Receive {
                batch: batch.clone()
            }
        ),
        Reply::Committed
    ));
    let binding = {
        let store = server.store.lock().unwrap();
        let account = store.active_account(selected).unwrap();
        assert_eq!(store.host_id, host);
        assert_ne!(account.registration.as_ref().unwrap().host_id, host);
        assert_eq!(
            account
                .stored_credential()
                .unwrap()
                .for_handoff(&handoff::desktop_id(selected))
                .unwrap(),
            batch.accounts[1].grant().unwrap()
        );
        assert_eq!(store.notes_id(selected), batch.accounts[0].id);
        assert_eq!(account.note, "Synthetic note");
        assert_eq!(
            account.operating.member_rules.sale_pricing,
            batch.accounts[1].sale_pricing
        );
        assert!(!account.operating.in_pool);
        assert!(current_rotation(&store).members.is_empty());
        assert!(server.pool.runtime().candidate_runtime_order().is_empty());
        account.operating.binding
    };
    // A new connection is stored, but not registered for dispatch until admitted.
    assert!(
        server
            .pool
            .auth
            .authority
            .tokens(&binding.to_string())
            .await
            .is_none()
    );

    let Action::Prepare { selection } = select(&server, selected) else {
        unreachable!()
    };
    assert!(matches!(
        exchange(
            &server,
            outgoing,
            Action::Prepare {
                selection: selection.clone()
            }
        ),
        Reply::Parked { .. }
    ));
    assert!(server.store.lock().unwrap().accounts.is_empty());
    assert!(
        server
            .pool
            .auth
            .authority
            .tokens(&binding.to_string())
            .await
            .is_none()
    );
    assert!(server.pool.runtime().candidate_runtime_order().is_empty());
    drop(server);
    let server = workspace(root.path());
    let Reply::Parked { batch: returned } =
        exchange(&server, outgoing, Action::Prepare { selection })
    else {
        panic!("retry after a lost response must return the parked data");
    };
    let mut expected = batch.clone();
    expected.accounts[1].in_pool = false;
    expected.rotation.clear();
    assert_eq!(
        handoff::fingerprint(&returned),
        handoff::fingerprint(&expected)
    );
    assert!(matches!(
        exchange(&server, outgoing, Action::Finish),
        Reply::Committed
    ));
    drop(server);
    let server = workspace(root.path());
    assert!(matches!(
        exchange(&server, outgoing, Action::Finish),
        Reply::Committed
    ));
    assert!(matches!(
        exchange(
            &server,
            incoming,
            Action::Receive {
                batch: batch.clone()
            }
        ),
        Reply::Committed
    ));
    let mut different = batch;
    different.accounts[0].label.push('!');
    let mut store = server.store.lock().unwrap();
    assert!(store.accounts.is_empty() && store.moves.parked.is_none());
    assert!(
        apply(
            &server,
            &mut store,
            incoming,
            Action::Receive { batch: different }
        )
        .is_err()
    );
}

#[test]
fn handoff_reservation_boundary_keeps_space_and_rejects_a_reused_identity() {
    let parked = from_wire(&row(OAuthClientKind::Codex, "parked", false)).unwrap();
    let journal = Journal {
        parked: Some(Parked {
            operation: Uuid::new_v4(),
            fingerprint: [0; 32],
            batch_fingerprint: None,
            selection: vec![],
            rows: vec![parked.clone()],
            routes: vec![],
            original_rotation: PoolRoutingPolicy::default(),
        }),
        ..Default::default()
    };
    let other = from_wire(&row(OAuthClientKind::Codex, "active", false)).unwrap();
    let full = vec![other.clone(); store::MAX_ACCOUNTS];
    journal.validate_inventory(&full[1..]).unwrap();
    assert_eq!(journal.validate_inventory(&full), Err(handoff::CONFLICT));
    let mut collision = other.clone();
    collision.id = parked.id;
    assert_eq!(
        journal.validate_inventory(&[collision]),
        Err(handoff::CONFLICT)
    );
    let mut collision = other;
    collision.identity = parked.identity.clone();
    assert_eq!(
        journal.validate_inventory(&[collision]),
        Err(handoff::CONFLICT)
    );
    let mut alternate = from_wire(&row(OAuthClientKind::ExcelBps, "parked", false)).unwrap();
    alternate.identity = parked.identity;
    journal.validate_inventory(&[alternate]).unwrap();
}

#[tokio::test]
async fn cancellation_restores_original_rotation_and_keeps_principals_reserved_while_parked() {
    let root = tempfile::tempdir().unwrap();
    let server = workspace(root.path());
    let rows = ["first", "second", "third"].map(|name| row(OAuthClientKind::ExcelBps, name, true));
    {
        let mut store = server.store.lock().unwrap();
        let accounts = rows
            .iter()
            .map(|row| {
                let mut account = from_wire(row).unwrap();
                account.operating.in_pool = true;
                account
            })
            .collect();
        assert!(
            commit(
                &server,
                &mut store,
                accounts,
                vec![],
                &rows.each_ref().map(|row| row.id),
                Journal::default(),
                Some(PoolRoutingPolicy {
                    members: rows.iter().map(|row| seat(row.id)).collect(),
                    ..Default::default()
                })
            )
            .is_ok()
        );
    }
    let selected = rows[1].id;
    let binding = server
        .store
        .lock()
        .unwrap()
        .active_account(selected)
        .unwrap()
        .operating
        .binding
        .to_string();
    assert!(server.pool.auth.authority.tokens(&binding).await.is_some());
    let id = Uuid::new_v4();
    let prepare = select(&server, selected);
    assert!(matches!(
        exchange(&server, id, prepare),
        Reply::Parked { .. }
    ));
    assert!(server.pool.auth.authority.tokens(&binding).await.is_none());
    let duplicate = from_wire(&row(OAuthClientKind::ExcelBps, "second", true)).unwrap();
    {
        let store = server.store.lock().unwrap();
        let mut attempted = store.accounts.clone();
        attempted.push(duplicate);
        assert_eq!(
            store.moves.validate_inventory(&attempted),
            Err(handoff::CONFLICT)
        );
        assert_eq!(
            current_rotation(&store).members,
            vec![seat(rows[0].id), seat(rows[2].id)]
        );
    }
    assert!(matches!(
        exchange(&server, id, Action::Cancel),
        Reply::Rejected { .. }
    ));
    assert!(matches!(
        exchange(&server, id, Action::Cancel),
        Reply::Rejected { .. }
    ));
    let restored = server
        .store
        .lock()
        .unwrap()
        .active_account(selected)
        .unwrap()
        .operating
        .binding
        .to_string();
    assert_ne!(restored, binding);
    assert!(server.pool.auth.authority.tokens(&restored).await.is_some());
    assert!(server.pool.auth.authority.tokens(&binding).await.is_none());
    let store = server.store.lock().unwrap();
    assert_eq!(
        current_rotation(&store).members,
        rows.each_ref().map(|row| seat(row.id))
    );
    assert_eq!(
        to_wire(store.active_account(selected).unwrap())
            .unwrap()
            .grant()
            .unwrap(),
        rows[1].grant().unwrap()
    );
}

#[tokio::test]
async fn a_conflicting_trash_entry_or_unsettled_refresh_does_not_move_the_account() {
    let root = tempfile::tempdir().unwrap();
    let server = workspace(root.path());
    let saved = row(OAuthClientKind::Codex, "synthetic-person", false);
    let selected = saved.id;
    {
        let mut store = server.store.lock().unwrap();
        let mut trashed = from_wire(&saved).unwrap();
        trashed.trash = Some(store::Trash {
            id: Uuid::new_v4(),
            at_ms: saved.created_at_ms,
        });
        store.accounts.push(trashed);
    }
    let duplicate = row(OAuthClientKind::Codex, "synthetic-person", false);
    let Reply::Rejected { code } = exchange(
        &server,
        Uuid::new_v4(),
        Action::Receive {
            batch: single(duplicate),
        },
    ) else {
        panic!("trash entry must reserve the provider principal");
    };
    assert_eq!(code, handoff::CONFLICT);
    {
        let mut store = server.store.lock().unwrap();
        store.accounts[0].trash = None;
        store.accounts[0].operating.rotation = Some(store::Secret("synthetic-checkpoint".into()));
    }
    let prepare = select(&server, selected);
    let mut store = server.store.lock().unwrap();
    assert!(apply(&server, &mut store, Uuid::new_v4(), prepare).is_err());
    assert!(store.active_account(selected).is_some());
    assert!(store.moves.parked.is_none());
}

#[test]
fn native_channel_rejects_browser_requests() {
    let mut headers = HeaderMap::new();
    assert!(!native_request(&headers));
    headers.insert(handoff::NATIVE_HEADER, "1".parse().unwrap());
    assert!(native_request(&headers));
    for name in ["origin", "referer", "sec-fetch-site"] {
        headers.insert(name, "https://localhost:14742".parse().unwrap());
        assert!(!native_request(&headers));
        headers.remove(name);
    }
}
