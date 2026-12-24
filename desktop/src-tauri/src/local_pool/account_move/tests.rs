use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};
use zenith_relay_core::{
    PoolRoutingMember,
    accounts::{AccountLoginNotes, AccountRouteGroup, SecretBackendError},
    pricing::{AccountModelPrice, AccountSalePricing, SalePriceTier, TokenRateSet},
    providers::chatgpt::SiwcRegistration,
};

#[derive(Default)]
struct FixtureSecrets(Mutex<(BTreeMap<String, String>, Option<String>)>);

impl SecretBackend for FixtureSecrets {
    fn save(&self, reference: &str, value: &str) -> std::result::Result<(), SecretBackendError> {
        let mut state = self.0.lock().unwrap();
        if state.1.as_ref().is_some_and(|id| reference.ends_with(id)) {
            return Err(SecretBackendError);
        }
        state.0.insert(reference.into(), value.into());
        Ok(())
    }

    fn load(&self, reference: &str) -> std::result::Result<Option<String>, SecretBackendError> {
        Ok(self.0.lock().unwrap().0.get(reference).cloned())
    }

    fn delete(&self, reference: &str) -> std::result::Result<(), SecretBackendError> {
        self.0.lock().unwrap().0.remove(reference);
        Ok(())
    }
}

struct Script<F>(F);

impl<F: Fn(Action) -> Result<Reply> + Send + Sync> Transport for Script<F> {
    async fn apply(&self, _: &Target, _: Uuid, action: Action) -> Result<Reply> {
        (self.0)(action)
    }
}

struct TestRoot(PathBuf);

impl TestRoot {
    fn new() -> Self {
        Self(crate::files::test_temp_root("account-move"))
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn target() -> Target {
    Target {
        origin: "https://localhost:14742".into(),
        workspace: Uuid::new_v4(),
    }
}

fn grant(kind: OAuthClientKind, subject: &str) -> StoredCodexCredentials {
    grant_with_email(kind, subject, "owner@example.test")
}

fn grant_with_email(kind: OAuthClientKind, subject: &str, email: &str) -> StoredCodexCredentials {
    grant_with_claims(
        kind,
        subject,
        email,
        serde_json::json!({
            "email": email,
            "iss": "https://auth.openai.com",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": subject, "chatgpt_user_id": subject,
            }
        }),
    )
}

fn grant_with_claims(
    kind: OAuthClientKind,
    subject: &str,
    email: &str,
    claims: serde_json::Value,
) -> StoredCodexCredentials {
    let registration = (kind == OAuthClientKind::Siwc).then(|| SiwcRegistration {
        client_id: "oaiapp_desktop_fixture".into(),
        host_id: format!("urn:uuid:{}", Uuid::new_v4()),
        issuer: "https://auth.openai.com".into(),
        subject: subject.into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: Some(31_000),
        requires_reauthentication: false,
    });
    let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
    StoredCodexCredentials::new(
        &handoff::desktop_id(Uuid::new_v4()),
        "fixture-access".into(),
        Some("fixture-refresh".into()),
        Some(format!("e30.{claims}.fixture")),
        Some(60_000),
        1_000,
        7,
        Some(email.into()),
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
    .with_proxy_url(Some(
        "http://test-user:test-pass@proxy.example.test:8080".into(),
    ))
    .unwrap()
    .replace_login_notes(AccountLoginNotes {
        email: Some(email),
        password: Some("fixture-password"),
        totp_secret: Some("GEZDGNBVGY3TQOJQ"),
        ..Default::default()
    })
    .unwrap()
}

fn record(grant: &StoredCodexCredentials, in_pool: bool) -> LocalAccountRecord {
    let mut row =
        new_account_record(grant, AccountAuthMode::OAuth, vec!["gpt-5".into()], 4, 12).unwrap();
    row.account.in_pool = in_pool;
    row.account.draining = in_pool;
    row.hosted_note = Some("Fixture note".into());
    row.imported_proxy_endpoint = Some("http://proxy.example.test:8080".into());
    row.discovered_models = Some(vec!["gpt-5".into()]);
    row.allowed_models = vec!["gpt-5".into()];
    row.excluded_models = vec!["gpt-5-mini".into()];
    row.purchase_cost_micro_usd = Some(25_000);
    row.sale_pricing = AccountSalePricing {
        discount_bps: Some(if in_pool { 1200 } else { 400 }),
        models: [(
            "gpt-5".into(),
            AccountModelPrice {
                discount_bps: Some(0),
                tiers: [(
                    SalePriceTier::Priority,
                    [(
                        200_000,
                        TokenRateSet {
                            input: Some(0),
                            output: Some(9_250_000),
                            ..TokenRateSet::EMPTY
                        },
                    )]
                    .into(),
                )]
                .into(),
            },
        )]
        .into(),
    };
    row
}

fn seat(id: &str) -> PoolRoutingMember {
    PoolRoutingMember {
        kind: PoolMemberKind::Account,
        id: id.into(),
        weight: 4,
        max_concurrency: 2,
        requests_per_minute: 0,
    }
}

fn seed(
    state: &DesktopState,
    secrets: &Secrets<FixtureSecrets>,
    rows: &[(LocalAccountRecord, StoredCodexCredentials)],
    gateway: GatewaySettings,
) {
    for (_, grant) in rows {
        secrets.credentials.save(grant).unwrap();
    }
    state
        .store()
        .unwrap()
        .commit_account_move(
            Some((rows.iter().map(|(row, _)| row.clone()).collect(), gateway)),
            None,
        )
        .unwrap();
}

fn legacy_pair() -> (Batch, Vec<Reservation>) {
    let email = "legacy@example.test";
    let grants = [OAuthClientKind::Codex, OAuthClientKind::Siwc].map(|kind| {
        grant_with_claims(
            kind,
            "legacy-owner",
            email,
            serde_json::json!({"email": email}),
        )
    });
    let accounts: Vec<_> = grants
        .iter()
        .map(|grant| {
            to_wire(
                &record(grant, false),
                &GatewaySettings::default(),
                grant.clone(),
            )
            .unwrap()
        })
        .collect();
    let batch = Batch {
        routes: vec![AccountRouteGroup {
            account_ids: accounts.iter().map(|row| row.id.to_string()).collect(),
            selected_account_id: accounts[1].id.to_string(),
            notes_account_id: None,
        }],
        accounts,
        rotation: vec![],
    };
    assert_eq!(batch.validate(), Err(handoff::CONFLICT));
    let reserved = materialize_rows(&batch, true)
        .unwrap()
        .iter()
        .map(|(row, grant)| Reservation::new(row, grant))
        .collect();
    (batch, reserved)
}

#[test]
fn handoff_reservation_boundary_keeps_space_and_rejects_a_reused_identity() {
    let grant = grant(OAuthClientKind::Codex, "parked");
    let parked = record(&grant, false);
    let reservation = Reservation::new(&parked, &grant);
    let job = Job {
        id: Uuid::new_v4(),
        target: target(),
        step: Step::Push {
            reserved: vec![reservation.clone()],
            fingerprint: [0; 32],
        },
    };
    let other = record(
        &grant_with_email(OAuthClientKind::Codex, "active", "active@example.test"),
        false,
    );
    let full = vec![other.clone(); MAX_LOCAL_ACCOUNTS];
    job.validate_inventory(&full[1..]).unwrap();
    assert!(job.validate_inventory(&full).is_err());
    let mut collision = other.clone();
    collision.account.id = parked.account.id;
    assert!(job.validate_inventory(&[collision]).is_err());
    let mut collision = other.clone();
    collision.account.identity.identity_hash = reservation.principal;
    assert!(job.validate_inventory(&[collision]).is_err());
    let mut collision = other;
    collision.handoff_principal = Some(reservation.grant_principal.unwrap());
    assert!(job.validate_inventory(&[collision]).is_err());
}

#[tokio::test]
async fn rejected_pre_upgrade_push_restores_only_the_sealed_selection() {
    let root = TestRoot::new();
    let path = root.0.join("relay");
    let state = DesktopState::open(path.clone()).unwrap();
    let secrets = Secrets::new(FixtureSecrets::default());
    let (batch, reserved) = legacy_pair();
    let job = Job {
        id: Uuid::new_v4(),
        target: target(),
        step: Step::Push {
            reserved,
            fingerprint: handoff::fingerprint(&batch).unwrap(),
        },
    };
    let mut sealed = Escrow {
        operation: job.id,
        target: job.target.clone(),
        batch: batch.clone(),
        original_rotation: PoolRoutingPolicy::default(),
    };
    let save = |escrow: &Escrow| {
        secrets
            .backend
            .save(ESCROW, &serde_json::to_string(escrow).unwrap())
            .unwrap()
    };
    write_job(&state, Some(job.clone())).unwrap();
    drop(state);
    let state = DesktopState::open(path).unwrap();
    let rejected = Script(|action| {
        let Action::Receive { batch } = action else {
            panic!("expected receive")
        };
        Ok(Reply::Rejected {
            code: batch.validate().unwrap_err().into(),
        })
    });
    sealed.target.workspace = Uuid::new_v4();
    save(&sealed);
    assert_eq!(
        continue_job(&state, &rejected, job.clone(), &secrets).await,
        Err(handoff::STORAGE)
    );
    sealed.target = job.target.clone();
    sealed.batch.accounts[0].label.push('!');
    save(&sealed);
    assert_eq!(
        continue_job(&state, &rejected, job.clone(), &secrets).await,
        Err(handoff::STORAGE)
    );
    assert!(state.store().unwrap().accounts().is_empty());
    sealed.batch = batch.clone();
    save(&sealed);
    assert_eq!(
        continue_job(&state, &rejected, job, &secrets).await,
        Err(handoff::CONFLICT)
    );
    assert!(pending(&state).unwrap().is_none());
    assert!(secrets.backend.load(ESCROW).unwrap().is_none());
    for row in &batch.accounts {
        assert_eq!(
            secrets
                .credentials
                .require(&handoff::desktop_id(row.id))
                .unwrap(),
            row.grant().unwrap()
        );
    }
    let store = state.store().unwrap();
    assert_eq!(store.accounts().len(), 2);
    assert_eq!(
        store.gateway().account_routes,
        handoff::remap_routes(&batch.routes, |id| {
            Ok(handoff::desktop_id(handoff::account_uuid(id)?))
        })
        .unwrap()
    );
}

#[tokio::test]
async fn partial_legacy_pull_is_bound_to_the_saved_job_grants_and_links() {
    let root = TestRoot::new();
    let state = DesktopState::open(root.0.join("relay")).unwrap();
    let secrets = Secrets::new(FixtureSecrets::default());
    let (batch, reserved) = legacy_pair();
    let selection = vec![Selection {
        id: batch.accounts[1].id,
        revision: Uuid::new_v4(),
    }];
    let mut job = Job {
        id: Uuid::new_v4(),
        target: target(),
        step: Step::Pull {
            selection: selection.clone(),
            reserved: vec![],
            fingerprint: None,
        },
    };
    write_job(&state, Some(job.clone())).unwrap();
    let install = |job: &Job, batch: Batch| install_destination(&state, job, batch, &secrets);
    assert_eq!(install(&job, batch.clone()), Err(handoff::CONFLICT));
    let fingerprint = Some(handoff::fingerprint(&batch).unwrap());
    job.step = Step::Pull {
        selection: selection.clone(),
        reserved: vec![],
        fingerprint,
    };
    assert_eq!(install(&job, batch.clone()), Err(handoff::PENDING));
    job.step = Step::Pull {
        selection,
        reserved,
        fingerprint,
    };
    assert_eq!(install(&job, batch.clone()), Err(handoff::PENDING));
    write_job(&state, Some(job.clone())).unwrap();
    secrets
        .credentials
        .save(&batch.accounts[0].grant().unwrap())
        .unwrap();
    let mut changed = batch.clone();
    changed.routes[0].notes_account_id = Some(batch.accounts[0].id.to_string());
    assert_eq!(install(&job, changed), Err(handoff::PENDING));
    assert!(state.store().unwrap().accounts().is_empty());
    install(&job, batch).unwrap();
    let store = state.store().unwrap();
    assert_eq!(store.gateway().account_routes.len(), 1);
    assert!(store.accounts().iter().all(|row| !row.account.in_pool));
}

#[tokio::test]
async fn move_round_trip_recovers_lost_commit_and_finish_with_the_same_grants() {
    let root = TestRoot::new();
    let home = root.0.join("codex");
    let path = root.0.join("relay");
    let state = DesktopState::open(path.clone()).unwrap();
    let secrets = Secrets::new(FixtureSecrets::default());
    let codex = grant(OAuthClientKind::Codex, "fixture-person");
    let siwc = grant(OAuthClientKind::Siwc, "fixture-person");
    let anchor = codex.local_account_id();
    let selected = siwc.local_account_id();
    let routes = vec![AccountRouteGroup {
        account_ids: vec![anchor.into(), selected.into()],
        selected_account_id: selected.into(),
        notes_account_id: Some(anchor.into()),
    }];
    let rows = [
        (record(&codex, false), codex.clone()),
        (record(&siwc, true), siwc.clone()),
    ];
    let gateway = GatewaySettings {
        account_routes: routes.clone(),
        pool_routing: Some(PoolRoutingPolicy {
            members: vec![seat(selected)],
            ..Default::default()
        }),
        ..Default::default()
    };
    seed(&state, &secrets, &rows, gateway);
    let remote = Mutex::new(None::<Batch>);
    let peer = Script(|action| {
        let Action::Receive { batch } = action else {
            panic!("expected receive")
        };
        assert!(secrets.credentials.load(anchor).unwrap().is_none());
        assert!(secrets.credentials.load(selected).unwrap().is_none());
        let mut remote = remote.lock().unwrap();
        if let Some(saved) = &*remote {
            assert_eq!(handoff::fingerprint(saved), handoff::fingerprint(&batch));
            return Ok(Reply::Committed);
        }
        assert_eq!(
            batch.rotation[0],
            seat(&handoff::account_uuid(anchor).unwrap().to_string())
        );
        assert_eq!(batch.accounts[0].grant().unwrap(), codex);
        assert_eq!(batch.accounts[1].grant().unwrap(), siwc);
        assert_eq!(batch.accounts[0].sale_pricing, rows[0].0.sale_pricing);
        assert_eq!(batch.accounts[1].sale_pricing, rows[1].0.sale_pricing);
        *remote = Some(batch);
        Err(handoff::UNAVAILABLE)
    });
    let target = target();
    assert_eq!(
        push_to(
            &state,
            &peer,
            target.clone(),
            &[selected.into()],
            &secrets,
            &home
        )
        .await,
        Err(handoff::UNAVAILABLE)
    );
    assert!(state.store().unwrap().accounts().is_empty());
    assert!(secrets.backend.load(ESCROW).unwrap().is_some());
    drop(state);
    let state = DesktopState::open(path.clone()).unwrap();
    let job = state.store().unwrap().account_move.clone().unwrap();
    continue_job(&state, &peer, job, &secrets).await.unwrap();
    assert!(pending(&state).unwrap().is_none());
    assert!(secrets.backend.load(ESCROW).unwrap().is_none());

    let finishes = Mutex::new(0);
    let returning = Script(|action| match action {
        Action::Prepare { .. } => Ok(Reply::Parked {
            batch: remote.lock().unwrap().take().unwrap(),
        }),
        Action::Finish => {
            assert_eq!(secrets.credentials.require(anchor).unwrap(), codex);
            assert_eq!(secrets.credentials.require(selected).unwrap(), siwc);
            let mut count = finishes.lock().unwrap();
            *count += 1;
            if *count == 1 {
                Err(handoff::UNAVAILABLE)
            } else {
                Ok(Reply::Committed)
            }
        }
        _ => panic!("expected prepare or finish"),
    });
    let selection = vec![Selection {
        id: handoff::account_uuid(selected).unwrap(),
        revision: Uuid::new_v4(),
    }];
    assert_eq!(
        pull_from(&state, &returning, target, selection, &secrets).await,
        Err(handoff::UNAVAILABLE)
    );
    assert!(matches!(
        state.store().unwrap().account_move.as_ref().unwrap().step,
        Step::PullInstalled
    ));
    drop(state);
    let state = DesktopState::open(path).unwrap();
    let job = state.store().unwrap().account_move.clone().unwrap();
    continue_job(&state, &returning, job, &secrets)
        .await
        .unwrap();
    let store = state.store().unwrap();
    assert!(store.account_move.is_none());
    assert_eq!(store.gateway().account_routes, routes);
    assert!(
        store
            .gateway()
            .pool_routing
            .as_ref()
            .unwrap()
            .members
            .is_empty()
    );
    for (expected, _) in &rows {
        let mut expected = expected.clone();
        expected.account.in_pool = false;
        expected.image_pool_enabled = false;
        assert_eq!(store.account(&expected.account.id), Some(&expected));
    }
}

#[tokio::test]
async fn move_busy_checkpoint_then_rejection_keeps_original_pool_order() {
    let root = TestRoot::new();
    let state = DesktopState::open(root.0.join("relay")).unwrap();
    let home = root.0.join("codex");
    let secrets = Secrets::new(FixtureSecrets::default());
    let rows = ["first", "second", "third"].map(|subject| {
        let grant = grant(OAuthClientKind::ExcelBps, subject);
        (record(&grant, true), grant)
    });
    let (_, picked) = &rows[1];
    let rotation = PoolRoutingPolicy {
        members: rows
            .iter()
            .map(|(_, grant)| seat(grant.local_account_id()))
            .collect(),
        ..Default::default()
    };
    seed(
        &state,
        &secrets,
        &rows,
        GatewaySettings {
            pool_routing: Some(rotation.clone()),
            ..Default::default()
        },
    );
    secrets
        .credentials
        .checkpoint_token_rotation(picked, None)
        .unwrap();
    let ids = [picked.local_account_id().to_owned()];
    #[cfg(windows)]
    let rejected_profile = {
        let path = super::super::commands::oauth::window::private_profile::account_path(
            &state.data_root(),
            picked.local_account_id(),
        );
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("synthetic-cookie"), "must-survive-rejection").unwrap();
        path
    };
    let no_wire = Script(|_| panic!("an uncertain rotation must not be sent"));
    let target = target();
    assert_eq!(
        push_to(&state, &no_wire, target.clone(), &ids, &secrets, &home).await,
        Err(handoff::BUSY)
    );
    assert!(pending(&state).unwrap().is_none());
    secrets
        .credentials
        .clear_token_rotation(picked.local_account_id())
        .unwrap();

    let rejected = Script(|action| {
        assert!(matches!(action, Action::Receive { .. }));
        Ok(Reply::Rejected {
            code: handoff::CONFLICT.into(),
        })
    });
    assert_eq!(
        push_to(&state, &rejected, target, &ids, &secrets, &home).await,
        Err(handoff::CONFLICT)
    );
    assert_eq!(
        secrets
            .credentials
            .require(picked.local_account_id())
            .unwrap(),
        *picked
    );
    let store = state.store().unwrap();
    assert!(store.account_move.is_none());
    assert_eq!(store.gateway().pool_routing.as_ref(), Some(&rotation));
    assert_eq!(store.accounts().len(), 3);
    #[cfg(windows)]
    assert_eq!(
        std::fs::read_to_string(rejected_profile.join("synthetic-cookie")).unwrap(),
        "must-survive-rejection"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn committed_move_removes_source_browser_storage_without_exporting_it() {
    use super::super::commands::oauth::window::private_profile::account_path;

    let root = TestRoot::new();
    let state = DesktopState::open(root.0.join("relay")).unwrap();
    let home = root.0.join("codex");
    let secrets = Secrets::new(FixtureSecrets::default());
    let card = grant(OAuthClientKind::Siwc, "card");
    let method = grant(OAuthClientKind::ExcelBps, "card");
    let unrelated = grant(OAuthClientKind::Codex, "unrelated");
    let rows = [
        (record(&card, false), card.clone()),
        (record(&method, false), method.clone()),
        (record(&unrelated, false), unrelated.clone()),
    ];
    seed(
        &state,
        &secrets,
        &rows,
        GatewaySettings {
            account_routes: vec![AccountRouteGroup {
                account_ids: vec![
                    card.local_account_id().into(),
                    method.local_account_id().into(),
                ],
                selected_account_id: card.local_account_id().into(),
                notes_account_id: None,
            }],
            ..Default::default()
        },
    );
    for grant in [&card, &method, &unrelated] {
        let path = account_path(&state.data_root(), grant.local_account_id());
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("synthetic-cookie"), "local-browser-only").unwrap();
    }
    let delivered = Mutex::new(None);
    let peer = Script(|action| match action {
        Action::Receive { batch } => {
            *delivered.lock().unwrap() = Some(batch);
            Ok(Reply::Committed)
        }
        _ => panic!("expected one committed receive"),
    });
    let selected = [card.local_account_id().to_owned()];
    push_to(&state, &peer, target(), &selected, &secrets, &home)
        .await
        .unwrap();
    for grant in [&card, &method] {
        assert!(!account_path(&state.data_root(), grant.local_account_id()).exists());
        assert!(
            secrets
                .credentials
                .load(grant.local_account_id())
                .unwrap()
                .is_none()
        );
    }
    let untouched = account_path(&state.data_root(), unrelated.local_account_id());
    assert_eq!(
        std::fs::read_to_string(untouched.join("synthetic-cookie")).unwrap(),
        "local-browser-only"
    );
    let batch = delivered.lock().unwrap().clone().unwrap();
    assert!(
        !serde_json::to_string(&batch)
            .unwrap()
            .contains("local-browser-only")
    );

    let destination_root = TestRoot::new();
    let destination = DesktopState::open(destination_root.0.join("relay")).unwrap();
    let destination_secrets = Secrets::new(FixtureSecrets::default());
    let selection = batch.accounts.first().map(|row| Selection {
        id: row.id,
        revision: Uuid::new_v4(),
    });
    let receive = Script(|action| match action {
        Action::Prepare { .. } => Ok(Reply::Parked {
            batch: batch.clone(),
        }),
        Action::Finish => Ok(Reply::Committed),
        _ => panic!("expected prepare and finish"),
    });
    pull_from(
        &destination,
        &receive,
        target(),
        selection.into_iter().collect(),
        &destination_secrets,
    )
    .await
    .unwrap();
    assert_eq!(destination.store().unwrap().accounts().len(), 2);
    let recipient_profile = account_path(&destination.data_root(), card.local_account_id());
    assert!(!recipient_profile.exists());
    std::fs::create_dir_all(&recipient_profile).unwrap();
    std::fs::write(
        recipient_profile.join("synthetic-cookie"),
        "recipient-created",
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(recipient_profile.join("synthetic-cookie")).unwrap(),
        "recipient-created"
    );
}

#[tokio::test]
async fn move_resumes_partial_install_without_releasing_server_escrow_early() {
    let root = TestRoot::new();
    let path = root.0.join("relay");
    let state = DesktopState::open(path.clone()).unwrap();
    let secrets = Secrets::new(FixtureSecrets::default());
    let first = grant(OAuthClientKind::ExcelBps, "first");
    let second = grant(OAuthClientKind::ExcelBps, "second");
    let rows = [&first, &second].map(|grant| record(grant, false));
    let batch = Batch {
        accounts: rows
            .iter()
            .zip([&first, &second])
            .map(|(row, grant)| to_wire(row, &GatewaySettings::default(), grant.clone()).unwrap())
            .collect(),
        routes: vec![],
        rotation: vec![],
    };
    let selection = batch
        .accounts
        .iter()
        .map(|row| Selection {
            id: row.id,
            revision: Uuid::new_v4(),
        })
        .collect();
    secrets.backend.0.lock().unwrap().1 = Some(second.local_account_id().into());
    let finished = Mutex::new(0);
    let peer = Script(|action| match action {
        Action::Prepare { .. } => Ok(Reply::Parked {
            batch: batch.clone(),
        }),
        Action::Finish => {
            *finished.lock().unwrap() += 1;
            Ok(Reply::Committed)
        }
        _ => panic!("expected prepare or finish"),
    });
    assert_eq!(
        pull_from(&state, &peer, target(), selection, &secrets).await,
        Err(handoff::STORAGE)
    );
    assert_eq!(*finished.lock().unwrap(), 0);
    assert!(state.store().unwrap().accounts().is_empty());
    assert_eq!(
        secrets
            .credentials
            .require(first.local_account_id())
            .unwrap(),
        first
    );
    assert!(
        secrets
            .credentials
            .load(second.local_account_id())
            .unwrap()
            .is_none()
    );
    let reauthorized = grant_with_email(OAuthClientKind::ExcelBps, "first", "new@example.test");
    let duplicate = record(&reauthorized, false);
    assert_ne!(duplicate.account.id, rows[0].account.id);
    assert_ne!(
        duplicate.account.identity.identity_hash,
        rows[0].account.identity.identity_hash
    );
    {
        let mut store = state.store().unwrap();
        let saved = store.account_move.clone().unwrap();
        assert!(
            store
                .commit_account_move(
                    Some((vec![duplicate], GatewaySettings::default())),
                    Some(saved)
                )
                .is_err()
        );
    }
    drop(state);
    let state = DesktopState::open(path).unwrap();
    secrets.backend.0.lock().unwrap().1 = None;
    let job = state.store().unwrap().account_move.clone().unwrap();
    continue_job(&state, &peer, job, &secrets).await.unwrap();
    assert_eq!(*finished.lock().unwrap(), 1);
    assert_eq!(
        secrets
            .credentials
            .require(second.local_account_id())
            .unwrap(),
        second
    );
    let store = state.store().unwrap();
    assert!(store.account_move.is_none());
    assert_eq!(store.accounts(), &rows);
}
