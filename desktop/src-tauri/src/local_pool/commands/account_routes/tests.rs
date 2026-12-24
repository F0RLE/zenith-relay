use super::*;
use crate::local_pool::{accounts::records::new_account_record, store::LocalPoolStore};
use base64::Engine;
use std::cell::RefCell;
use zenith_relay_core::{
    PoolMemberKind, PoolRoutingMember,
    automations::{AccountSelector, WakeExecutionPolicy, WakeModelPolicy, WakeTrigger},
    providers::chatgpt::SiwcRegistration,
    quota::QuotaWindowKind,
};

fn same_route_owner(
    left_record: &LocalAccountRecord,
    left: &StoredCodexCredentials,
    right_record: &LocalAccountRecord,
    right: &StoredCodexCredentials,
) -> bool {
    route_identity(left_record, left).same_owner(&route_identity(right_record, right))
}

#[test]
fn linked_route_lookup_distinguishes_saved_members_from_other_groups() {
    let gateway = GatewaySettings {
        account_routes: vec![
            zenith_relay_core::accounts::AccountRouteGroup {
                account_ids: vec!["account_excel".into(), "account_siwc".into()],
                selected_account_id: "account_siwc".into(),
                notes_account_id: Some("account_excel".into()),
            },
            zenith_relay_core::accounts::AccountRouteGroup {
                account_ids: vec!["other_codex".into(), "other_excel".into()],
                selected_account_id: "other_codex".into(),
                notes_account_id: None,
            },
        ],
        ..Default::default()
    };
    assert!(route_is_linked(&gateway, "account_siwc", "account_excel"));
    assert!(route_is_linked(&gateway, "account_excel", "account_siwc"));
    assert!(!route_is_linked(&gateway, "account_siwc", "other_excel"));
    assert!(!route_is_linked(&gateway, "standalone", "account_excel"));
    assert!(!route_is_linked(&gateway, "account_siwc", "missing"));
}

#[tokio::test]
async fn linked_route_switch_recovers_without_the_previous_credentials() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    let state = state();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let current_id = format!("account_lost_{suffix}");
    let next_id = format!("account_saved_{suffix}");
    let (mut current, _) = connection(
        &current_id,
        OAuthClientKind::Siwc,
        "workspace",
        "user",
        "owner@example.test",
    );
    let (next, grant) = connection(
        &next_id,
        OAuthClientKind::Codex,
        "workspace",
        "user",
        "owner@example.test",
    );
    current.account.auth_state = zenith_relay_core::accounts::AccountAuthState::RequiresReauth(
        zenith_relay_core::accounts::ReauthReason::InvalidGrant,
    );
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    credentials.save(&grant).unwrap();
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.account_routes = vec![AccountRouteGroup {
            account_ids: vec![current_id.clone(), next_id.clone()],
            selected_account_id: current_id.clone(),
            notes_account_id: Some(current_id.clone()),
        }];
        let automations = store.automations().clone();
        store
            .replace_account_routes(vec![current, next], gateway, automations)
            .unwrap();
    }
    assert!(credentials.load(&current_id).unwrap().is_none());
    // A stale renderer may still request attachment of an already linked route.
    select_account_route(&state, current_id.clone(), next_id.clone(), true, false)
        .await
        .unwrap();
    let selected = state
        .store()
        .unwrap()
        .gateway()
        .account_route_group(&next_id)
        .unwrap()
        .clone();
    assert_eq!(selected.selected_account_id, next_id);
    assert_eq!(
        selected.notes_account_id.as_deref(),
        Some(current_id.as_str())
    );
    assert!(credentials.load(&current_id).unwrap().is_none());
    credentials.delete(&next_id).unwrap();
    cleanup(state).await;
}

#[tokio::test]
async fn quota_attachment_keeps_siwc_selected_and_refuses_an_independent_pool_member() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    let state = state();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let current_id = format!("account_siwc_{suffix}");
    let reader_id = format!("account_quota_{suffix}");
    let (mut current, current_grant) = connection(
        &current_id,
        OAuthClientKind::Siwc,
        "workspace",
        "user",
        "owner@example.test",
    );
    let (mut reader, reader_grant) = connection(
        &reader_id,
        OAuthClientKind::ExcelBps,
        "workspace",
        "user",
        "owner@example.test",
    );
    current.account.in_pool = true;
    current.weight = 7;
    reader.account.in_pool = true;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    credentials.save(&current_grant).unwrap();
    credentials.save(&reader_grant).unwrap();
    let save = |reader: &LocalAccountRecord| {
        let mut store = state.store().unwrap();
        let gateway = store.gateway().clone();
        let automations = store.automations().clone();
        store
            .replace_account_routes(vec![current.clone(), reader.clone()], gateway, automations)
            .unwrap();
    };
    save(&reader);
    let rejected = select_account_route(&state, current_id.clone(), reader_id.clone(), true, true)
        .await
        .unwrap_err();
    assert_eq!(rejected.code, ErrorCode::Conflict);
    assert!(state.store().unwrap().gateway().account_routes.is_empty());

    reader.account.in_pool = false;
    save(&reader);
    select_account_route(&state, current_id.clone(), reader_id.clone(), true, true)
        .await
        .unwrap();
    {
        let store = state.store().unwrap();
        let group = store.gateway().account_route_group(&reader_id).unwrap();
        assert_eq!(group.selected_account_id, current_id);
        assert_eq!(group.notes_account_id.as_deref(), Some(current_id.as_str()));
        let siwc = store
            .accounts()
            .iter()
            .find(|record| record.account.id == current_id)
            .unwrap();
        assert!(siwc.account.in_pool);
        assert_eq!(siwc.weight, 7);
        assert!(
            store
                .accounts()
                .iter()
                .any(|record| record.account.id == reader_id && !record.account.in_pool)
        );
    }
    credentials.delete(&current_id).unwrap();
    credentials.delete(&reader_id).unwrap();
    cleanup(state).await;
}

#[test]
fn saved_route_candidates_filter_by_method_and_reject_ambiguous_matches() {
    let (accounts, grants) = RouteGrantReads::fixture(
        [
            ("source", OAuthClientKind::Codex),
            ("excel", OAuthClientKind::ExcelBps),
            ("siwc-one", OAuthClientKind::Siwc),
            ("siwc-two", OAuthClientKind::Siwc),
        ]
        .map(|(id, kind)| connection(id, kind, "workspace", "user", "owner@example.test")),
    );
    let gateway = GatewaySettings::default();
    let scan =
        |kind| saved_route_candidates(&accounts, &gateway, "source", kind, |id| grants.require(id));
    assert_eq!(scan(None).unwrap(), ["excel", "siwc-one", "siwc-two"]);
    assert_eq!(scan(Some(OAuthClientKind::ExcelBps)).unwrap(), ["excel"]);
    assert!(scan(Some(OAuthClientKind::Codex)).unwrap().is_empty());
    assert_eq!(
        scan(Some(OAuthClientKind::Siwc)).unwrap_err().code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn pairwise_siwc_card_links_excel_for_quota_then_switches_to_fresh_codex() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    let state = state();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let owner_id = format!("account_siwc_{suffix}");
    let reader_id = format!("account_excel_{suffix}");
    let codex_id = format!("account_codex_{suffix}");
    let email = "owner@example.test";
    let (mut owner, siwc) = connection_with_claims(
        &owner_id,
        OAuthClientKind::Siwc,
        "registration",
        "pairwise",
        email,
        serde_json::json!({}),
    );
    let (reader, excel) = connection(
        &reader_id,
        OAuthClientKind::ExcelBps,
        "workspace",
        "user",
        email,
    );
    owner.account.in_pool = true;
    owner.weight = 7;
    let (standalone, codex) = connection(
        &codex_id,
        OAuthClientKind::Codex,
        "workspace",
        "user",
        email,
    );
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    credentials.save(&siwc).unwrap();
    credentials.save(&excel).unwrap();
    credentials.save(&codex).unwrap();
    {
        let mut store = state.store().unwrap();
        let gateway = store.gateway().clone();
        let tasks = store.automations().clone();
        store
            .replace_account_routes(vec![owner, reader, standalone], gateway, tasks)
            .unwrap();
    }
    let link = || select_account_route(&state, owner_id.clone(), reader_id.clone(), true, true);
    // A saved grant with the same email is not enough. A targeted OAuth
    // completion reusing that grant must bind it to the original card.
    assert_eq!(link().await.unwrap_err().code, ErrorCode::Conflict);
    let completed =
        super::super::oauth::commit_synthetic_card_login(&state, &owner_id, &excel, true).await;
    assert_eq!(completed.account.id, reader_id);
    assert!(completed.account.token_generation > excel.generation());
    let (unrelated, _) = connection(
        "unrelated",
        OAuthClientKind::Codex,
        "elsewhere",
        "another-user",
        "other@example.test",
    );
    remember_card_sign_in(&state, None, &unrelated);
    assert!(CompletedCardSignIn::take_for(&state, "other", &reader_id).is_none());
    assert!(CompletedCardSignIn::take_for(&state, &owner_id, "other").is_none());
    link().await.unwrap();
    assert!(CompletedCardSignIn::take_for(&state, &owner_id, &reader_id).is_none());
    {
        let store = state.store().unwrap();
        let group = store.gateway().account_route_group(&owner_id).unwrap();
        assert_eq!(group.account_ids, [owner_id.clone(), reader_id.clone()]);
        assert_eq!(group.selected_account_id, owner_id);
        assert!(store.account(&owner_id).unwrap().account.in_pool);
        assert!(!store.account(&reader_id).unwrap().account.in_pool);
        assert_eq!(store.account(&owner_id).unwrap().weight, 7);
    }
    // Both entries now use the existing switch command, with no new OAuth.
    for (from, to) in [(&owner_id, &reader_id), (&reader_id, &owner_id)] {
        select_account_route(&state, from.clone(), to.clone(), false, false)
            .await
            .unwrap();
        let store = state.store().unwrap();
        assert!(store.gateway().account_route_is_selected(to));
        assert!(store.account(to).unwrap().account.in_pool);
        assert!(!store.account(from).unwrap().account.in_pool);
    }
    let attach = || select_account_route(&state, owner_id.clone(), codex_id.clone(), true, false);
    assert_eq!(attach().await.unwrap_err().code, ErrorCode::Conflict);
    let completed =
        super::super::oauth::commit_synthetic_card_login(&state, &owner_id, &codex, false).await;
    assert_eq!(completed.account.id, codex_id);
    attach().await.unwrap();
    assert!(CompletedCardSignIn::take_for(&state, &owner_id, &codex_id).is_none());
    {
        let store = state.store().unwrap();
        let group = store.gateway().account_route_group(&owner_id).unwrap();
        assert_eq!(
            group.account_ids,
            [owner_id.clone(), reader_id.clone(), codex_id.clone()]
        );
        assert_eq!(group.selected_account_id, codex_id);
        // Selecting Codex links the method without enabling pooled routing.
        assert!(store.accounts().iter().all(|row| !row.account.in_pool));
    }
    credentials.delete(&codex_id).unwrap();
    credentials.delete(&owner_id).unwrap();
    credentials.delete(&reader_id).unwrap();
    cleanup(state).await;
}

#[test]
fn route_switch_and_move_wait_only_for_physical_accounts_in_their_group() {
    let ids = ["other".into(), "account_codex".into()];
    let mut occupied = std::collections::BTreeSet::from([
        "source:account_codex".to_string(),
        "account:unrelated".into(),
    ]);
    assert!(!routes_have_active_requests(&ids, &occupied));
    occupied.insert("account:account_codex".into());
    assert!(routes_have_active_requests(&ids, &occupied));
    assert!(!routes_have_active_requests(&ids, &Default::default()));
}

fn connection(
    id: &str,
    kind: OAuthClientKind,
    workspace: &str,
    user: &str,
    email: &str,
) -> (LocalAccountRecord, StoredCodexCredentials) {
    // A SIWC registration and its pairwise subject are not the shared
    // workspace and user used by the other methods in these fixtures.
    let (shared_workspace, shared_user) = if kind == OAuthClientKind::Siwc {
        ("workspace", "user")
    } else {
        (workspace, user)
    };
    connection_with_claims(
        id,
        kind,
        workspace,
        user,
        email,
        serde_json::json!({
            "chatgpt_account_id": shared_workspace, "chatgpt_user_id": shared_user,
        }),
    )
}

fn connection_with_claims(
    id: &str,
    kind: OAuthClientKind,
    workspace: &str,
    user: &str,
    email: &str,
    auth: serde_json::Value,
) -> (LocalAccountRecord, StoredCodexCredentials) {
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::json!({
            "email": email, "email_verified": true, "iss": "https://auth.openai.com",
            "https://api.openai.com/auth": auth,
        })
        .to_string(),
    );
    let registration = (kind == OAuthClientKind::Siwc).then(|| SiwcRegistration {
        client_id: "oaiapp_synthetic_route".into(),
        host_id: "urn:uuid:synthetic-route".into(),
        issuer: "https://auth.openai.com".into(),
        subject: user.into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    });
    let provider_account_id = registration
        .as_ref()
        .map_or_else(|| workspace.into(), SiwcRegistration::identity_key);
    let credentials = StoredCodexCredentials::new(
        id,
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        Some(format!("e30.{payload}.synthetic")),
        Some(60_000),
        1,
        1,
        Some(email.into()),
        Some(provider_account_id),
        Some(user.into()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(kind)
    .with_siwc_registration(registration)
    .unwrap();
    let mut account = new_account_record(
        &credentials,
        AccountAuthMode::OAuth,
        vec!["model-synthetic".into()],
        0,
        1,
    )
    .unwrap();
    account.account.id = id.into();
    (account, credentials)
}

fn records() -> Vec<LocalAccountRecord> {
    vec![
        connection(
            "account_codex",
            OAuthClientKind::Codex,
            "workspace",
            "user",
            "owner@example.test",
        )
        .0,
        connection(
            "account_excel",
            OAuthClientKind::ExcelBps,
            "workspace",
            "user",
            "owner@example.test",
        )
        .0,
    ]
}

#[derive(Default)]
struct RouteGrantReads {
    grants: BTreeMap<String, StoredCodexCredentials>,
    reads: RefCell<BTreeMap<String, usize>>,
}

impl RouteGrantReads {
    fn fixture(
        connections: impl IntoIterator<Item = (LocalAccountRecord, StoredCodexCredentials)>,
    ) -> (Vec<LocalAccountRecord>, Self) {
        let (accounts, grants) = connections
            .into_iter()
            .map(|(record, grant)| {
                let id = record.account.id.clone();
                (record, (id, grant))
            })
            .unzip();
        (
            accounts,
            Self {
                grants,
                ..Self::default()
            },
        )
    }

    fn require(&self, id: &str) -> Result<StoredCodexCredentials> {
        *self.reads.borrow_mut().entry(id.to_owned()).or_default() += 1;
        self.grants
            .get(id)
            .cloned()
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "Missing synthetic grant"))
    }

    fn assert_read_once(&self, ids: &[&str]) {
        let expected = ids.iter().map(|id| ((*id).to_owned(), 1)).collect();
        assert_eq!(self.reads.take(), expected);
    }
}

#[test]
fn fresh_card_link_rejects_wrong_targets_changed_grants_imports_and_partial_conflicts() {
    let email = "owner@example.test";
    for case in [
        "valid",
        "different-purpose",
        "other-card",
        "other-grant",
        "expired",
        "import",
        "import-reader",
        "workspace",
        "user",
        "email",
        "linked",
    ] {
        let hints = match case {
            "workspace" => serde_json::json!({"chatgpt_account_id": "different"}),
            "user" => serde_json::json!({"chatgpt_user_id": "different"}),
            _ => serde_json::json!({}),
        };
        let mut connections = vec![
            connection_with_claims("siwc", OAuthClientKind::Siwc, "client", "sub", email, hints),
            connection(
                "native",
                OAuthClientKind::Codex,
                "workspace",
                "user",
                if case == "email" {
                    "other@example.test"
                } else {
                    email
                },
            ),
        ];
        if case == "linked" {
            connections.push(connection(
                "third",
                OAuthClientKind::ExcelBps,
                "workspace",
                "user",
                email,
            ));
        }
        let (mut accounts, grants) = RouteGrantReads::fixture(connections);
        let mut login = CompletedCardSignIn {
            source: ("siwc".into(), accounts[0].account.token_version()),
            peer: None,
            destination: ("native".into(), accounts[1].account.token_version()),
            purpose: AuthPurpose::ReadQuota,
            completed: Instant::now(),
        };
        let mut gateway = GatewaySettings::default();
        match case {
            "different-purpose" => login.purpose = AuthPurpose::Attach,
            "other-card" => login.source.0 = "other".into(),
            "other-grant" => accounts[1].account.token_generation += 1,
            "expired" => login.completed -= std::time::Duration::from_secs(61),
            "import" => accounts[0].account.auth_mode = AccountAuthMode::ImportedToken,
            "import-reader" => accounts[1].account.auth_mode = AccountAuthMode::ImportedToken,
            "linked" => gateway.account_routes.push(AccountRouteGroup {
                account_ids: vec!["native".into(), "third".into()],
                selected_account_id: "native".into(),
                notes_account_id: None,
            }),
            _ => {}
        }
        assert!(
            saved_route_candidates(&accounts, &gateway, "siwc", None, |id| grants.require(id))
                .unwrap()
                .is_empty()
        );
        let result = prepare_account_route(
            &accounts,
            gateway,
            "siwc",
            "native",
            RouteChange {
                attach: true,
                quota_only: true,
                completed: Some(login),
            },
            |id| grants.require(id),
        );
        assert_eq!(result.is_ok(), case == "valid", "{case}");
    }
}

#[test]
fn attaching_routes_reuses_grants_for_identity_and_pool_validation() {
    let (accounts, grants) = RouteGrantReads::fixture(
        [
            ("source", OAuthClientKind::ExcelBps),
            ("native", OAuthClientKind::Codex),
            ("destination", OAuthClientKind::Siwc),
        ]
        .map(|(id, kind)| connection(id, kind, "workspace", "user", "owner@example.test")),
    );
    let gateway = GatewaySettings {
        account_routes: vec![AccountRouteGroup {
            account_ids: vec!["source".into(), "native".into()],
            selected_account_id: "source".into(),
            notes_account_id: Some("native".into()),
        }],
        ..Default::default()
    };
    let prepared = prepare_account_route(
        &accounts,
        gateway,
        "source",
        "destination",
        RouteChange {
            attach: true,
            quota_only: false,
            completed: None,
        },
        |id| grants.require(id),
    )
    .unwrap()
    .unwrap();

    assert_eq!(
        prepared.group.account_ids,
        ["source", "native", "destination"]
    );
    assert_eq!(prepared.group.selected_account_id, "destination");
    assert_eq!(prepared.group.notes_account_id.as_deref(), Some("native"));
    assert_eq!(prepared.selected_kind, OAuthClientKind::Siwc);
    grants.assert_read_once(&["source", "native", "destination"]);
}

#[test]
fn route_rollback_preserves_new_quota_generation_and_unrelated_accounts() {
    let mut previous = records();
    previous[0].account.in_pool = true;
    previous[0].image_pool_enabled = true;
    let mut current = previous.clone();
    current[0].image_pool_enabled = false;
    current[0].account.in_pool = !previous[0].account.in_pool;
    current[0].account.quota.limit_reached = true;
    current[0].account.token_generation = 77;
    current[1].weight = 42;
    restore_route_records(&mut current, &previous[..1]).unwrap();
    assert_eq!(current[0].account.in_pool, previous[0].account.in_pool);
    assert!(current[0].image_pool_enabled);
    assert!(current[0].account.quota.limit_reached);
    assert_eq!(current[0].account.token_generation, 77);
    assert_eq!(current[1].weight, 42);
    assert!(restore_route_records(&mut [], &previous[..1]).is_err());
}

#[test]
fn rollback_does_not_partially_restore_a_group_with_a_replaced_connection() {
    let mut previous = records();
    previous[0].account.in_pool = true;
    previous[0].image_pool_enabled = true;
    let mut current = previous.clone();
    current[0].account.in_pool = false;
    current[0].image_pool_enabled = false;
    current[1].account.identity.identity_hash = "replacement".into();
    let before = current.clone();

    let error = restore_route_records(&mut current, &previous).unwrap_err();

    assert_eq!(error.code, ErrorCode::RecoveryRequired);
    assert_eq!(current, before);
}

#[test]
fn route_selection_leaves_all_settings_unchanged_if_a_group_member_is_missing() {
    let mut accounts = records();
    accounts[0].account.in_pool = true;
    accounts[0].image_pool_enabled = true;
    let mut gateway = GatewaySettings::default();
    let original_accounts = accounts.clone();
    let original_gateway = gateway.clone();
    let group = AccountRouteGroup {
        account_ids: vec![
            "account_codex".into(),
            "account_excel".into(),
            "absent".into(),
        ],
        selected_account_id: "account_excel".into(),
        notes_account_id: None,
    };

    let error = select_group_records(
        &mut accounts,
        &mut gateway,
        "account_codex",
        OAuthClientKind::ExcelBps,
        group,
    )
    .unwrap_err();

    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(accounts, original_accounts);
    assert_eq!(gateway, original_gateway);
}

#[test]
fn siwc_network_inheritance_requires_the_same_workspace_and_user_as_linking() {
    let email = "owner@example.test";
    let (original, grant) = connection(
        "account_siwc",
        OAuthClientKind::Siwc,
        "registration",
        "pairwise",
        email,
    );
    for (workspace, user, allowed) in [
        ("workspace", "user", true),
        ("different", "user", false),
        ("workspace", "different", false),
    ] {
        let (candidate, credentials) = connection(
            "account_excel",
            OAuthClientKind::ExcelBps,
            workspace,
            user,
            email,
        );
        let result = verify_route_source(
            &GatewaySettings::default(),
            std::slice::from_ref(&original),
            "account_siwc",
            &candidate,
            &credentials,
            |_| Ok(grant.clone()),
        );
        assert_eq!(result.is_ok(), allowed);
    }
}

#[test]
fn scoped_siwc_login_requires_matching_native_evidence_on_a_linked_card() {
    let email = "owner@example.test";
    // A scoped SIWC registration exposes no shared workspace or user IDs.
    let (original, grant) = connection_with_claims(
        "account_siwc",
        OAuthClientKind::Siwc,
        "registration",
        "pairwise",
        email,
        serde_json::json!({}),
    );
    let (candidate, credentials) = connection(
        "account_excel",
        OAuthClientKind::ExcelBps,
        "workspace",
        "user",
        email,
    );
    verify_route_source(
        &GatewaySettings::default(),
        std::slice::from_ref(&original),
        "account_siwc",
        &candidate,
        &credentials,
        |_| Ok(grant.clone()),
    )
    .unwrap();

    let (other, other_credentials) = connection(
        "account_excel_other",
        OAuthClientKind::ExcelBps,
        "workspace",
        "user",
        "other@example.test",
    );
    let error = verify_route_source(
        &GatewaySettings::default(),
        std::slice::from_ref(&original),
        "account_siwc",
        &other,
        &other_credentials,
        |_| Ok(grant.clone()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.diagnostic.as_ref().and_then(|d| d.reason.as_deref()),
        Some("card_identity_unconfirmed")
    );

    // Both native methods agree, even though SIWC lacks cross-client IDs.
    let group_gateway = GatewaySettings {
        account_routes: vec![AccountRouteGroup {
            account_ids: vec!["account_siwc".into(), "account_codex".into()],
            selected_account_id: "account_siwc".into(),
            notes_account_id: None,
        }],
        ..Default::default()
    };
    let (codex, codex_grant) = connection(
        "account_codex",
        OAuthClientKind::Codex,
        "workspace",
        "user",
        email,
    );
    verify_route_source(
        &group_gateway,
        &[original.clone(), codex],
        "account_siwc",
        &candidate,
        &credentials,
        |id| {
            Ok(if id == "account_siwc" {
                grant.clone()
            } else {
                codex_grant.clone()
            })
        },
    )
    .unwrap();
}

#[test]
fn fresh_codex_extends_siwc_excel_only_with_current_matching_grants() {
    let email = "owner@example.test";
    for case in [
        "ok",
        "workspace",
        "user",
        "email",
        "missing",
        "rotated",
        "saved",
    ] {
        let (mut accounts, grants) = RouteGrantReads::fixture([
            connection_with_claims(
                "siwc",
                OAuthClientKind::Siwc,
                "client",
                "sub",
                email,
                serde_json::json!({}),
            ),
            connection(
                "excel",
                OAuthClientKind::ExcelBps,
                if case == "workspace" {
                    "other"
                } else {
                    "workspace"
                },
                if case == "user" { "other" } else { "user" },
                if case == "email" {
                    "other@example.test"
                } else {
                    email
                },
            ),
            connection("codex", OAuthClientKind::Codex, "workspace", "user", email),
        ]);
        let gateway = GatewaySettings {
            account_routes: vec![AccountRouteGroup {
                account_ids: vec!["excel".into(), "siwc".into()],
                selected_account_id: "siwc".into(),
                notes_account_id: Some("excel".into()),
            }],
            ..Default::default()
        };
        let login = CompletedCardSignIn {
            source: ("siwc".into(), accounts[0].account.token_version()),
            peer: Some(("excel".into(), accounts[1].account.token_version())),
            destination: ("codex".into(), accounts[2].account.token_version()),
            purpose: AuthPurpose::Attach,
            completed: Instant::now(),
        };
        if case == "rotated" {
            accounts[1].account.token_generation += 1;
        }
        let read = |id: &str| {
            if case == "missing" && id == "excel" {
                return Err(conflict("missing peer"));
            }
            grants.require(id)
        };
        let network = verify_route_source(
            &gateway,
            &accounts,
            "siwc",
            &accounts[2],
            &grants.require("codex").unwrap(),
            read,
        );
        assert_eq!(network.is_ok(), matches!(case, "ok" | "saved"), "{case}");
        let result = prepare_account_route(
            &accounts,
            gateway,
            "siwc",
            "codex",
            RouteChange {
                attach: true,
                quota_only: false,
                completed: (case != "saved").then_some(login),
            },
            read,
        );
        assert_eq!(result.is_ok(), case == "ok", "{case}");
        if let Ok(Some(prepared)) = result {
            assert_eq!(prepared.group.account_ids, ["excel", "siwc", "codex"]);
            assert_eq!(prepared.group.selected_account_id, "codex");
            assert_eq!(prepared.group.notes_account_id.as_deref(), Some("excel"));
        }
    }
}

#[test]
fn routes_require_same_principal_and_keep_workspace_boundaries() {
    let (native_record, native) = connection(
        "account_codex",
        OAuthClientKind::Codex,
        "workspace",
        "user",
        "owner@example.test",
    );
    for (workspace, user, allowed) in [
        ("workspace", "user", true),
        ("other", "user", false),
        ("workspace", "other", false),
    ] {
        let (record, credentials) = connection(
            "account_excel",
            OAuthClientKind::ExcelBps,
            workspace,
            user,
            "owner@example.test",
        );
        assert_eq!(
            same_route_owner(&native_record, &native, &record, &credentials),
            allowed
        );
    }
    assert!(!same_route_owner(
        &native_record,
        &native,
        &native_record,
        &native
    ));
}

#[test]
fn siwc_association_uses_original_identity_not_editable_login_notes() {
    let (record, native) = connection(
        "account_codex",
        OAuthClientKind::Codex,
        "workspace",
        "user",
        "owner@example.test",
    );
    let (siwc_record, siwc) = connection(
        "account_siwc",
        OAuthClientKind::Siwc,
        "registration-synthetic",
        "subject",
        "owner@example.test",
    );
    assert!(same_route_owner(&record, &native, &siwc_record, &siwc));
    let (other_record, original) = connection(
        "account_other",
        OAuthClientKind::Siwc,
        "registration-other",
        "other",
        "other@example.test",
    );
    let other = StoredCodexCredentials::new(
        "account_other",
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        original.id_token().map(str::to_string),
        Some(60_000),
        1,
        1,
        Some("owner@example.test".into()),
        Some("registration-other".into()),
        Some("other".into()),
        None,
        None,
        false,
    )
    .unwrap()
    .with_oauth_client_kind(OAuthClientKind::Siwc);
    assert!(!same_route_owner(&record, &native, &other_record, &other));
}

#[test]
fn route_association_after_email_change_reuses_the_original_record() {
    let (original, old_grant) = connection(
        "account_original",
        OAuthClientKind::Siwc,
        "registration",
        "subject",
        "old@example.test",
    );
    let (renewed, new_grant) = connection(
        "account_original",
        OAuthClientKind::Siwc,
        "registration",
        "subject",
        "new@example.test",
    );
    let (reader, reader_grant) = connection(
        "account_quota",
        OAuthClientKind::ExcelBps,
        "workspace",
        "user",
        "new@example.test",
    );
    let gateway = GatewaySettings::default();
    let plan = |record: &LocalAccountRecord, credentials: &StoredCodexCredentials| {
        let accounts = [record.clone(), reader.clone()];
        let identities = RouteIdentityReads::new(&accounts, |saved| {
            let grant = if saved.account.id == reader.account.id {
                &reader_grant
            } else {
                credentials
            };
            Ok(route_identity(saved, grant))
        });
        identities.associate(&gateway, "account_original", "account_quota")
    };
    assert_eq!(
        plan(&original, &old_grant).unwrap_err().code,
        ErrorCode::Conflict
    );
    let group = plan(&renewed, &new_grant).unwrap();
    assert_eq!(group.account_ids, ["account_original", "account_quota"]);
}

#[test]
fn siwc_cannot_bridge_codex_and_bps_from_different_workspaces_or_users() {
    let (native_record, native) = connection(
        "account_codex",
        OAuthClientKind::Codex,
        "workspace",
        "user",
        "owner@example.test",
    );
    let (siwc_record, siwc) = connection(
        "account_siwc",
        OAuthClientKind::Siwc,
        "registration",
        "subject",
        "owner@example.test",
    );
    let connections = [(&siwc_record, siwc), (&native_record, native)];
    for (workspace, user, allowed) in [
        ("workspace", "user", true),
        ("other", "user", false),
        ("workspace", "other", false),
    ] {
        let (record, credentials) = connection(
            "account_excel",
            OAuthClientKind::ExcelBps,
            workspace,
            user,
            "owner@example.test",
        );
        assert_eq!(
            same_route_owner(connections[0].0, &connections[0].1, &record, &credentials),
            allowed
        );
        assert_eq!(
            validate_route_connection(&connections, &record, &credentials).is_ok(),
            allowed
        );
    }
    let (record, credentials) = connection(
        "account_duplicate",
        OAuthClientKind::Siwc,
        "registration",
        "subject",
        "owner@example.test",
    );
    assert!(validate_route_connection(&connections, &record, &credentials).is_err());
}

fn automation(selector: AccountSelector) -> WakeTask {
    WakeTask {
        weekly_reset_remaining_basis_points: None,
        id: "wake_synthetic".into(),
        enabled: true,
        account_selector: selector,
        window_kinds: [QuotaWindowKind::Primary].into(),
        model_policy: WakeModelPolicy::LightestSupported,
        trigger: WakeTrigger::QuotaFull,
        fallback_schedule: None,
        execution_policy: WakeExecutionPolicy::Automatic,
        jitter_seconds: 0,
        max_attempts_per_cycle: 1,
        created_at_ms: 1,
        updated_at_ms: 1,
    }
}

#[test]
fn automations_follow_the_group_without_changing_unrelated_targets_or_selectors() {
    let destination = &records()[1];
    let group = vec![
        "account_codex".into(),
        "account_siwc".into(),
        "account_excel".into(),
    ];
    let selector = AccountSelector::AccountIds(
        [
            "account_codex".into(),
            "account_siwc".into(),
            "account_excel".into(),
            "unrelated".into(),
        ]
        .into(),
    );
    let mut tasks = vec![
        automation(selector),
        automation(AccountSelector::AllEligible),
        automation(AccountSelector::Tags(["work".into()].into())),
        automation(AccountSelector::AccountIds(["unrelated".into()].into())),
    ];
    let unrelated = tasks[1..].to_vec();
    select_automation_route(&mut tasks, &group, destination, OAuthClientKind::ExcelBps).unwrap();
    assert_eq!(
        tasks[0].account_selector,
        AccountSelector::AccountIds(["account_excel".into(), "unrelated".into()].into())
    );
    assert_eq!(tasks[0].created_at_ms, 1);
    assert!(tasks[0].updated_at_ms > 1);
    assert_eq!(&tasks[1..], unrelated.as_slice());
}

#[test]
fn an_enabled_explicit_automation_blocks_unsupported_or_excluded_route_models() {
    let mut accounts = records();
    let group = vec!["account_codex".into(), "account_excel".into()];
    let mut task = automation(AccountSelector::AccountIds(["account_codex".into()].into()));
    task.model_policy = WakeModelPolicy::Explicit("model-synthetic".into());
    let mut supported = vec![task.clone()];
    select_automation_route(
        &mut supported,
        &group,
        &accounts[1],
        OAuthClientKind::ExcelBps,
    )
    .unwrap();
    assert_eq!(
        supported[0].account_selector,
        AccountSelector::AccountIds(["account_excel".into()].into())
    );
    let mut tasks = vec![task.clone()];
    accounts[1].excluded_models.push("model-synthetic".into());
    assert!(
        select_automation_route(&mut tasks, &group, &accounts[1], OAuthClientKind::ExcelBps)
            .is_err()
    );
    assert_eq!(tasks, vec![task.clone()]);
    accounts[1].excluded_models.clear();
    accounts[1].models.clear();
    assert!(
        select_automation_route(&mut tasks, &group, &accounts[1], OAuthClientKind::ExcelBps)
            .is_err()
    );
    assert_eq!(tasks, vec![task]);
    tasks[0].enabled = false;
    select_automation_route(&mut tasks, &group, &accounts[1], OAuthClientKind::ExcelBps).unwrap();
    assert!(!tasks[0].enabled);
    assert_eq!(
        tasks[0].account_selector,
        AccountSelector::AccountIds(["account_excel".into()].into())
    );
}

#[test]
fn codex_selection_does_not_retarget_enabled_pool_automations() {
    let accounts = records();
    let group = vec!["account_codex".into(), "account_excel".into()];
    let task = automation(AccountSelector::AccountIds(["account_excel".into()].into()));
    let mut tasks = vec![task.clone()];
    assert!(
        select_automation_route(&mut tasks, &group, &accounts[0], OAuthClientKind::Codex).is_err()
    );
    assert_eq!(tasks, vec![task]);
    tasks[0].enabled = false;
    select_automation_route(&mut tasks, &group, &accounts[0], OAuthClientKind::Codex).unwrap();
    assert!(!tasks[0].enabled);
}

#[test]
fn selecting_a_route_preserves_quota_identity_and_one_pool_members_weight() {
    let mut accounts = records();
    accounts[0].account.in_pool = true;
    accounts[0].image_pool_enabled = true;
    accounts[0].weight = 7;
    accounts[0].purchase_cost_micro_usd = Some(12_500_000);
    accounts[1].account.in_pool = true;
    accounts[1].account.quota.limit_reached = true;
    let identity = accounts[1].account.identity.clone();
    let mut settings = GatewaySettings::default();
    settings
        .pool_routing
        .as_mut()
        .unwrap()
        .members
        .push(PoolRoutingMember {
            kind: PoolMemberKind::Account,
            id: "account_codex".into(),
            weight: 7,
            max_concurrency: 2,
            requests_per_minute: 17,
        });
    select_records(
        &mut accounts,
        &mut settings,
        "account_codex",
        "account_excel",
        true,
        OAuthClientKind::ExcelBps,
    )
    .unwrap();
    assert!(!accounts[0].account.in_pool);
    assert!(accounts[1].account.in_pool);
    assert!(accounts.iter().all(|account| !account.image_pool_enabled));
    assert!(!settings.account_route_is_selected("account_codex"));
    assert!(settings.account_route_is_selected("account_excel"));
    assert_eq!(accounts[1].weight, 7);
    assert_eq!(accounts[1].purchase_cost_micro_usd, Some(12_500_000));
    assert_eq!(accounts[1].account.identity, identity);
    assert!(accounts[1].account.quota.limit_reached);
    let policy = settings.pool_routing_for(&[], &accounts);
    assert_eq!(policy.members.len(), 1);
    assert_eq!(policy.members[0].id, "account_excel");
    assert_eq!(policy.members[0].max_concurrency, 2);
    assert_eq!(policy.members[0].requests_per_minute, 17);
    settings.account_routes[0].notes_account_id = Some("account_codex".into());
    // Clearing the cost on the selected route must survive switching back.
    accounts[1].purchase_cost_micro_usd = None;
    assert!(
        select_records(
            &mut accounts,
            &mut settings,
            "account_codex",
            "account_excel",
            false,
            OAuthClientKind::ExcelBps,
        )
        .is_err()
    );
    select_records(
        &mut accounts,
        &mut settings,
        "account_excel",
        "account_codex",
        false,
        OAuthClientKind::Codex,
    )
    .unwrap();
    assert!(!accounts[0].account.in_pool);
    assert!(!accounts[1].account.in_pool);
    assert_eq!(accounts[0].purchase_cost_micro_usd, None);
    assert!(accounts.iter().all(|account| !account.image_pool_enabled));
    assert!(settings.pool_routing.as_ref().unwrap().members.is_empty());
    assert_eq!(
        settings.account_routes[0].notes_account_id.as_deref(),
        Some("account_codex")
    );
}

#[test]
fn excel_siwc_round_trip_reuses_saved_connections_after_restart_and_stale_attach() {
    let root = crate::files::test_temp_root("excel-siwc-route-round-trip");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut excel = records().remove(1);
    excel.account.in_pool = true;
    excel.weight = 7;
    excel.account.quota.limit_reached = true;
    let excel_identity = excel.account.identity.clone();
    let siwc = connection(
        "account_siwc",
        OAuthClientKind::Siwc,
        "siwc-workspace",
        "siwc-user",
        "owner@example.test",
    )
    .0;
    let mut accounts = vec![excel, siwc];
    store
        .replace_account_routes(
            accounts.clone(),
            store.gateway().clone(),
            store.automations().clone(),
        )
        .unwrap();
    let mut gateway = store.gateway().clone();
    let card = gateway
        .account_cards
        .id("account_excel")
        .unwrap()
        .to_owned();
    assert_ne!(
        gateway.account_cards.id("account_siwc"),
        Some(card.as_str())
    );
    select_records(
        &mut accounts,
        &mut gateway,
        "account_excel",
        "account_siwc",
        true,
        OAuthClientKind::Siwc,
    )
    .unwrap();
    gateway.account_routes[0].notes_account_id = Some("account_excel".into());
    store
        .replace_account_routes(accounts, gateway, store.automations().clone())
        .unwrap();
    drop(store);
    let store = LocalPoolStore::open(root.clone()).unwrap();
    let mut accounts = store.accounts().to_vec();
    let mut gateway = store.gateway().clone();
    assert!(route_is_linked(&gateway, "account_siwc", "account_excel"));
    for id in ["account_excel", "account_siwc"] {
        assert_eq!(gateway.account_cards.id(id), Some(card.as_str()));
        assert_eq!(gateway.account_device_profile_id(id), "account_excel");
    }
    let before = accounts.clone();
    assert!(
        select_records(
            &mut accounts,
            &mut gateway,
            "account_excel",
            "account_siwc",
            true,
            OAuthClientKind::Siwc,
        )
        .is_err()
    );
    assert_eq!(accounts, before);
    select_records(
        &mut accounts,
        &mut gateway,
        "account_siwc",
        "account_excel",
        true,
        OAuthClientKind::ExcelBps,
    )
    .unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(gateway.account_routes.len(), 1);
    let group = &gateway.account_routes[0];
    assert_eq!(group.account_ids, ["account_excel", "account_siwc"]);
    assert_eq!(group.selected_account_id, "account_excel");
    assert_eq!(group.notes_account_id.as_deref(), Some("account_excel"));
    assert!(accounts[0].account.in_pool);
    assert!(!accounts[1].account.in_pool);
    assert_eq!(accounts[0].account.identity, excel_identity);
    assert!(accounts[0].account.quota.limit_reached);
    assert_eq!(accounts[0].weight, 7);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn matching_siwc_registration_duplicates_join_the_existing_excel_group_without_losing_grants() {
    let root = crate::files::test_temp_root("duplicate-siwc-route");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut connections = [
        connection(
            "siwc_live",
            OAuthClientKind::Siwc,
            "registration-one",
            "subject-one",
            "owner@example.test",
        ),
        connection(
            "account_excel",
            OAuthClientKind::ExcelBps,
            "workspace",
            "user",
            "owner@example.test",
        ),
        connection(
            "siwc_expired",
            OAuthClientKind::Siwc,
            "registration-two",
            "subject-two",
            "owner@example.test",
        ),
    ];
    connections[1].0.account.in_pool = true;
    connections[2].0.account.in_pool = true;
    connections[2].0.weight = 7;
    connections[2].0.account.auth_state = serde_json::from_value(serde_json::json!({
        "state": "requires_reauth", "reason": "token_rotation_recovery_required"
    }))
    .unwrap();
    let secrets = connections
        .iter()
        .map(|(_, credentials)| credentials.clone())
        .collect::<Vec<_>>();
    let mut accounts = connections
        .iter()
        .map(|(record, _)| record.clone())
        .collect::<Vec<_>>();
    let original_quota = accounts[1].account.quota.clone();
    let mut gateway = store.gateway().clone();
    gateway.account_routes.push(AccountRouteGroup {
        account_ids: vec!["siwc_live".into(), "account_excel".into()],
        selected_account_id: "account_excel".into(),
        notes_account_id: Some("siwc_live".into()),
    });
    gateway.pool_routing.as_mut().unwrap().members = vec![
        PoolRoutingMember {
            kind: PoolMemberKind::Account,
            id: "account_excel".into(),
            weight: 2,
            max_concurrency: 1,
            requests_per_minute: 0,
        },
        PoolRoutingMember {
            kind: PoolMemberKind::Account,
            id: "siwc_expired".into(),
            weight: 7,
            max_concurrency: 3,
            requests_per_minute: 0,
        },
    ];
    let identities = RouteIdentityReads::new(&accounts, |record| {
        let (_, grant) = connections
            .iter()
            .find(|(saved, _)| saved.account.id == record.account.id)
            .unwrap();
        Ok(route_identity(record, grant))
    });
    let group = identities
        .associate(&gateway, "siwc_expired", "account_excel")
        .unwrap();
    select_group_records(
        &mut accounts,
        &mut gateway,
        "siwc_expired",
        OAuthClientKind::ExcelBps,
        group,
    )
    .unwrap();
    assert_eq!(gateway.account_routes.len(), 1);
    assert_eq!(
        gateway.account_routes[0].account_ids,
        ["siwc_live", "account_excel", "siwc_expired"]
    );
    assert_eq!(
        gateway.account_routes[0].notes_account_id.as_deref(),
        Some("siwc_live")
    );
    assert_eq!(
        accounts
            .iter()
            .filter(|record| record.account.in_pool)
            .count(),
        1
    );
    assert!(accounts[1].account.in_pool);
    assert_eq!(accounts[1].account.quota, original_quota);
    assert_eq!(accounts[1].weight, 7);
    let members = &gateway.pool_routing.as_ref().unwrap().members;
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id, "account_excel");
    assert_eq!(members[0].max_concurrency, 3);
    store
        .replace_account_routes(accounts, gateway, store.automations().clone())
        .unwrap();
    drop(store);
    let store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(store.accounts().len(), 3);
    assert_eq!(
        store
            .gateway()
            .account_route_group("siwc_expired")
            .unwrap()
            .selected_account_id,
        "account_excel"
    );
    assert!(
        connections
            .iter()
            .zip(&secrets)
            .all(|((_, credentials), before)| credentials.matches_snapshot(before))
    );
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn candidate_scan_reads_each_grant_once_and_checks_the_whole_group() {
    let (mut accounts, mut grants) = RouteGrantReads::fixture(
        [
            ("source", OAuthClientKind::Codex, "user"),
            ("expired", OAuthClientKind::Siwc, "original-subject"),
            ("active", OAuthClientKind::Siwc, "new-subject"),
            ("peer", OAuthClientKind::ExcelBps, "user"),
        ]
        .map(|(id, kind, user)| connection(id, kind, "workspace", user, "owner@example.test")),
    );
    accounts[1].account.auth_state = zenith_relay_core::accounts::AccountAuthState::RequiresReauth(
        zenith_relay_core::accounts::ReauthReason::InvalidGrant,
    );
    let gateway = GatewaySettings {
        account_routes: vec![AccountRouteGroup {
            account_ids: vec!["expired".into(), "active".into(), "peer".into()],
            selected_account_id: "expired".into(),
            notes_account_id: None,
        }],
        ..Default::default()
    };
    let scan = |accounts: &[LocalAccountRecord], grants: &RouteGrantReads| {
        saved_route_candidates(
            accounts,
            &gateway,
            "source",
            Some(OAuthClientKind::Siwc),
            |id| grants.require(id),
        )
    };
    let expected_reads = ["source", "expired", "active", "peer"];
    assert_eq!(scan(&accounts, &grants).unwrap(), ["active"]);
    grants.assert_read_once(&expected_reads);

    assert!(grants.grants.remove("peer").is_some());
    assert!(scan(&accounts, &grants).unwrap().is_empty());
    grants.assert_read_once(&expected_reads);

    let (peer, grant) = connection(
        "peer",
        OAuthClientKind::ExcelBps,
        "other-workspace",
        "user",
        "owner@example.test",
    );
    accounts[3] = peer;
    grants.grants.insert("peer".into(), grant);
    assert!(scan(&accounts, &grants).unwrap().is_empty());
    grants.assert_read_once(&expected_reads);

    assert!(grants.grants.remove("source").is_some());
    assert_eq!(
        scan(&accounts, &grants).unwrap_err().code,
        ErrorCode::NotFound
    );
    grants.assert_read_once(&["source"]);
}

#[test]
fn route_selection_is_atomic_restart_safe_and_rejects_duplicate_membership() {
    let root = crate::files::test_temp_root("account-routes");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut accounts = records();
    accounts[0].account.in_pool = true;
    let mut settings = store.gateway().clone();
    let mut automations = store.automations().clone();
    automations
        .tasks
        .push(automation(AccountSelector::AccountIds(
            ["account_codex".into()].into(),
        )));
    automations
        .weekly_reset_fingerprints
        .insert("unrelated".into(), "synthetic-cycle".into());
    let ids = select_records(
        &mut accounts,
        &mut settings,
        "account_codex",
        "account_excel",
        true,
        OAuthClientKind::ExcelBps,
    )
    .unwrap();
    select_automation_route(
        &mut automations.tasks,
        &ids,
        &accounts[1],
        OAuthClientKind::ExcelBps,
    )
    .unwrap();
    store
        .replace_account_routes(accounts.clone(), settings.clone(), automations.clone())
        .unwrap();
    let mut invalid = accounts;
    invalid[0].account.in_pool = true;
    let mut invalid_automations = automations.clone();
    invalid_automations.tasks.clear();
    assert!(
        store
            .replace_account_routes(invalid, settings.clone(), invalid_automations)
            .is_err()
    );
    assert_eq!(store.automations(), &automations);
    drop(store);
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(store.gateway().account_routes, settings.account_routes);
    assert_eq!(store.automations(), &automations);
    assert_eq!(
        store.automations().tasks[0].account_selector,
        AccountSelector::AccountIds(["account_excel".into()].into())
    );
    assert!(!store.account("account_codex").unwrap().account.in_pool);
    let remaining = vec![store.account("account_codex").unwrap().clone()];
    store.replace_accounts_and_keys(remaining, vec![]).unwrap();
    assert!(store.gateway().account_routes.is_empty());
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
