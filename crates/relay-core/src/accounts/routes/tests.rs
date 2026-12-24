use super::*;
use crate::providers::chatgpt::OAuthClientKind;
use std::collections::BTreeMap;

type AccountRouteIdentity = super::AccountRouteIdentity<OAuthClientKind>;

fn identity(kind: OAuthClientKind, workspace: &str, user: &str) -> AccountRouteIdentity {
    AccountRouteIdentity {
        client_kind: kind,
        provider_account_id: Some(workspace.into()),
        provider_user_id: Some(user.into()),
        original_login_email: Some("owner@example.test".into()),
        hints: if kind == OAuthClientKind::Siwc {
            RouteHints {
                has_issuer: true,
                email_verified: true,
                workspace: Some("workspace".into()),
                subject: Some("user".into()),
                conflict: false,
            }
        } else {
            RouteHints {
                has_issuer: true,
                email_verified: true,
                ..Default::default()
            }
        },
    }
}

#[test]
fn fresh_link_is_pinned_to_both_grants_and_never_joins_a_group() {
    let mut siwc = identity(OAuthClientKind::Siwc, "registration", "pairwise");
    siwc.hints.workspace = None;
    let excel = identity(OAuthClientKind::ExcelBps, "workspace", "user");
    let proof = || FreshCardLogin {
        source: ("a", 1),
        destination: ("b", 2),
        completed: Instant::now(),
    };
    let check = |proof: FreshCardLogin<'_, i32>, groups: &[AccountRouteGroup]| {
        proof.link(groups, ("a", 1, &siwc), ("b", 2, &excel))
    };
    let group = check(proof(), &[]).unwrap();
    assert_eq!(group.account_ids, ["a", "b"]);
    assert!(check(proof(), &[group]).is_none());
    let mut expired = proof();
    expired.completed -= Duration::from_secs(60);
    assert!(check(expired, &[]).is_none());
    for (source, destination) in [
        (("a", 3), ("b", 2)),
        (("a", 1), ("b", 4)),
        (("other", 1), ("b", 2)),
        (("a", 1), ("other", 2)),
    ] {
        let changed = FreshCardLogin {
            source,
            destination,
            ..proof()
        };
        assert!(check(changed, &[]).is_none());
    }
    siwc.hints.subject = Some("other".into());
    assert!(
        proof()
            .link(&[], ("a", 1, &siwc), ("b", 2, &excel))
            .is_none()
    );
}

#[test]
fn siwc_to_excel_distinguishes_missing_evidence_from_a_different_workspace() {
    let mut siwc = identity(OAuthClientKind::Siwc, "registration", "pairwise");
    let excel = identity(OAuthClientKind::ExcelBps, "workspace", "user");
    assert_eq!(validate_account_route_principals(&[&siwc, &excel]), Ok(()));
    assert!(!siwc.matches_scoped_card_login(&excel));
    siwc.hints.subject = None;
    assert!(siwc.matches_scoped_card_login(&excel));
    assert!(!excel.matches_scoped_card_login(&siwc));
    assert_eq!(
        validate_account_route_principals(&[&siwc, &excel]),
        Err(MISSING_ROUTE_IDS)
    );
    siwc.hints.workspace = Some("different".into());
    assert!(!siwc.matches_scoped_card_login(&excel));
    let error = validate_account_route_principals(&[&siwc, &excel]).unwrap_err();
    assert!(error.contains("workspaces differ"));
}

#[test]
fn scoped_card_login_does_not_establish_workspace_ownership_or_override_conflicts() {
    let mut siwc = identity(OAuthClientKind::Siwc, "registration", "pairwise");
    let mut reader = identity(OAuthClientKind::Codex, "workspace", "user");
    siwc.hints.workspace = None;
    siwc.hints.subject = None;
    assert!(siwc.matches_scoped_card_login(&reader));
    assert!(!siwc.same_owner(&reader));
    siwc.hints.subject = Some("other".into());
    assert!(!siwc.matches_scoped_card_login(&reader));
    siwc.hints.subject = None;
    reader.hints.conflict = true;
    assert!(!siwc.matches_scoped_card_login(&reader));
    reader.hints.conflict = false;
    reader.hints.has_issuer = false;
    assert!(!siwc.matches_scoped_card_login(&reader));
    reader.hints.has_issuer = true;
    siwc.hints.email_verified = false;
    assert!(!siwc.matches_scoped_card_login(&reader));
    siwc.hints.email_verified = true;
    reader.hints.email_verified = false;
    assert!(!siwc.matches_scoped_card_login(&reader));
    reader.hints.email_verified = true;
    reader.provider_user_id = None;
    assert!(!siwc.matches_scoped_card_login(&reader));
    reader.provider_user_id = Some("user".into());
    reader.provider_account_id = Some(" ".into());
    assert!(!siwc.matches_scoped_card_login(&reader));
    reader.provider_account_id = Some("workspace".into());
    for email in [None, Some("".into()), Some("other@example.test".into())] {
        reader.original_login_email = email;
        assert!(!siwc.matches_scoped_card_login(&reader));
    }
}

#[test]
fn even_partial_conflicting_workspace_or_user_vetoes_a_pinned_login_in_both_directions() {
    let native = identity(OAuthClientKind::ExcelBps, "workspace", "user");
    let mut scoped = identity(OAuthClientKind::Siwc, "registration", "scoped");
    for hints in [
        RouteHints::default(),
        RouteHints {
            workspace: Some("workspace".into()),
            ..Default::default()
        },
        RouteHints {
            subject: Some("user".into()),
            ..Default::default()
        },
        RouteHints {
            workspace: Some("other".into()),
            ..Default::default()
        },
        RouteHints {
            subject: Some("other".into()),
            ..Default::default()
        },
        RouteHints {
            conflict: true,
            ..Default::default()
        },
    ] {
        scoped.hints = hints;
        assert!(!native.same_owner(&scoped));
        assert!(!scoped.same_owner(&native));
    }
}

fn group(ids: &[&str], selected: &str) -> AccountRouteGroup {
    AccountRouteGroup {
        account_ids: ids.iter().map(|id| (*id).into()).collect(),
        selected_account_id: selected.into(),
        notes_account_id: None,
    }
}

fn associate_with(
    groups: &[AccountRouteGroup],
    current: &str,
    next: &str,
    identities: &BTreeMap<String, AccountRouteIdentity>,
) -> Result<AccountRouteGroup, &'static str> {
    associate_account_route_groups(
        groups,
        current,
        next,
        |id| identities.get(id).ok_or("Missing synthetic identity"),
        std::convert::identity,
    )
}

#[test]
fn route_scope_distinguishes_selected_linked_and_standalone_connections() {
    let groups = [
        group(&["native-reader", "selected"], "selected"),
        group(&["other-reader", "other-selected"], "other-selected"),
    ];
    let linked = AccountRouteScope::resolve(&groups, "native-reader");
    assert_eq!(linked.selected_id(), "selected");
    assert_eq!(linked.device_profile_id(), "native-reader");
    assert_eq!(
        AccountRouteScope::resolve(&groups, "selected").device_profile_id(),
        "native-reader"
    );
    assert_eq!(
        linked.connection_ids().collect::<Vec<_>>(),
        ["native-reader", "selected"]
    );
    assert!(linked.contains("selected"));
    assert!(!linked.contains("other-reader"));
    assert!(!linked.contains("standalone"));

    let standalone = AccountRouteScope::resolve(&groups, "standalone");
    assert_eq!(standalone.selected_id(), "standalone");
    assert_eq!(standalone.device_profile_id(), "standalone");
    assert_eq!(
        standalone.connection_ids().collect::<Vec<_>>(),
        ["standalone"]
    );
    assert!(!standalone.contains("selected"));
}

#[test]
fn route_identity_preserves_client_principal_and_workspace_boundaries() {
    let native = identity(OAuthClientKind::Codex, "workspace", "user");
    let mut bps = identity(OAuthClientKind::ExcelBps, "workspace", "user");
    bps.original_login_email = Some("renamed@example.test".into());
    assert!(native.same_owner(&bps));
    assert!(!native.same_owner(&identity(OAuthClientKind::ExcelBps, "other", "user")));
    assert!(!native.same_owner(&identity(OAuthClientKind::ExcelBps, "workspace", "other")));
    assert!(!native.same_owner(&native));
    let mut missing = identity(OAuthClientKind::ExcelBps, "workspace", "user");
    missing.provider_user_id = None;
    assert!(!native.same_owner(&missing));
    missing.provider_account_id = None;
    assert!(!native.same_owner(&missing));
}

#[test]
fn same_siwc_registration_remains_associable_after_email_changes() {
    let original = identity(OAuthClientKind::Siwc, "pinned-registration", "subject");
    let mut updated = identity(OAuthClientKind::Siwc, "pinned-registration", "subject");
    updated.original_login_email = Some("renamed@example.test".into());
    assert!(original.same_principal(&updated));

    // Neither the raw subject nor the registration key links to another client or workspace.
    updated.provider_account_id = Some("another-registration".into());
    assert!(!original.same_principal(&updated));
    updated
        .provider_account_id
        .clone_from(&original.provider_account_id);
    updated.client_kind = OAuthClientKind::ExcelBps;
    assert!(!original.same_principal(&updated));
}

#[test]
fn siwc_requires_original_identity_and_cannot_bridge_other_workspaces() {
    let mut siwc = identity(OAuthClientKind::Siwc, "siwc-workspace", "siwc-user");
    siwc.original_login_email = Some(" OWNER@example.test ".into());
    let native = identity(OAuthClientKind::Codex, "workspace", "user");
    assert!(siwc.same_owner(&native));
    assert!(!siwc.same_owner(&identity(OAuthClientKind::ExcelBps, "other", "user")));
    assert!(
        validate_account_route_connection(
            [siwc],
            &identity(OAuthClientKind::ExcelBps, "workspace", "user"),
        )
        .is_ok()
    );
    assert!(
        validate_account_route_connection(
            [identity(OAuthClientKind::Siwc, "siwc", "user"), native],
            &identity(OAuthClientKind::ExcelBps, "other", "user"),
        )
        .is_err()
    );
    for email in [None, Some(" ".into()), Some("other@example.test".into())] {
        let mut siwc = identity(OAuthClientKind::Siwc, "workspace", "user");
        siwc.original_login_email = email;
        assert!(!siwc.same_owner(&identity(OAuthClientKind::Codex, "workspace", "user")));
    }
    assert!(
        validate_account_route_connection(
            [identity(OAuthClientKind::Siwc, "workspace", "user")],
            &identity(OAuthClientKind::Siwc, "workspace", "user"),
        )
        .is_err()
    );
}

#[test]
fn route_group_validation_preserves_membership_and_note_ownership() {
    let valid = group(&["codex", "siwc", "bps"], "siwc");
    assert!(validate_account_route_groups(std::slice::from_ref(&valid)).is_ok());
    assert!(validate_account_route_groups(&[]).is_ok());
    for invalid in [
        group(&["codex"], "codex"),
        group(&["codex", "codex"], "codex"),
        group(&["", "siwc"], "siwc"),
        group(&["codex", "siwc"], "missing"),
        AccountRouteGroup {
            notes_account_id: Some("missing".into()),
            ..valid.clone()
        },
    ] {
        assert!(validate_account_route_groups(&[invalid]).is_err());
    }
    assert!(
        validate_account_route_groups(&[valid.clone(), group(&["codex", "other"], "other")])
            .is_err()
    );
    let excessive = AccountRouteGroup {
        account_ids: (0..=MAX_ROUTE_CONNECTIONS)
            .map(|index| format!("grant-{index}"))
            .collect(),
        selected_account_id: "grant-0".into(),
        notes_account_id: None,
    };
    assert!(validate_account_route_groups(&[excessive]).is_err());
    let with_notes = AccountRouteGroup {
        notes_account_id: Some("codex".into()),
        ..valid
    };
    let serialized = serde_json::to_value(&with_notes).unwrap();
    assert_eq!(serialized["selectedAccountId"], "siwc");
    assert_eq!(serialized["notesAccountId"], "codex");
    assert_eq!(
        serde_json::from_value::<AccountRouteGroup>(serialized).unwrap(),
        with_notes
    );
    let legacy: AccountRouteGroup = serde_json::from_value(serde_json::json!({
        "accountIds": ["codex", "bps"], "selectedAccountId": "bps"
    }))
    .unwrap();
    assert_eq!(legacy.notes_account_id, None);
}

#[test]
fn selecting_routes_is_pure_and_rejects_stale_or_associated_connections() {
    let original = AccountRouteGroup {
        notes_account_id: Some("codex".into()),
        ..group(&["codex", "siwc"], "siwc")
    };
    let groups = vec![original.clone(), group(&["other", "other-bps"], "other")];
    assert!(select_account_route_group(&groups, "codex", "siwc", false).is_err());
    assert!(select_account_route_group(&groups, "siwc", "other", true).is_err());
    assert!(select_account_route_group(&groups, "siwc", "missing", false).is_err());
    assert!(select_account_route_group(&groups, "siwc", "siwc", true).is_err());
    let selected = select_account_route_group(&groups, "siwc", "bps", true).unwrap();
    assert_eq!(selected.account_ids, ["codex", "siwc", "bps"]);
    assert_eq!(selected.selected_account_id, "bps");
    assert_eq!(selected.notes_account_id.as_deref(), Some("codex"));
    assert_eq!(groups[0], original);
    let new_group = select_account_route_group(&[], "codex", "bps", true).unwrap();
    assert_eq!(new_group, group(&["codex", "bps"], "bps"));
}

#[test]
fn explicit_association_preserves_duplicate_siwc_grants_and_checks_every_identity() {
    let existing = group(&["siwc-live", "bps"], "bps");
    let mut identities = BTreeMap::from([
        (
            "siwc-live".into(),
            identity(OAuthClientKind::Siwc, "registration-one", "subject-one"),
        ),
        (
            "siwc-expired".into(),
            identity(OAuthClientKind::Siwc, "registration-two", "subject-two"),
        ),
        (
            "bps".into(),
            identity(OAuthClientKind::ExcelBps, "workspace", "user"),
        ),
    ]);
    let merged = associate_with(
        std::slice::from_ref(&existing),
        "siwc-expired",
        "bps",
        &identities,
    )
    .unwrap();
    assert_eq!(merged.account_ids, ["siwc-live", "bps", "siwc-expired"]);
    assert_eq!(merged.selected_account_id, "bps");
    assert!(validate_account_route_groups(&[merged]).is_ok());
    identities
        .get_mut("siwc-live")
        .unwrap()
        .original_login_email = Some("another@example.test".into());
    assert!(
        associate_with(
            std::slice::from_ref(&existing),
            "siwc-expired",
            "bps",
            &identities
        )
        .is_err()
    );
    identities.remove("siwc-live");
    assert!(associate_with(&[existing], "siwc-expired", "bps", &identities).is_err());
}

#[test]
fn merging_groups_keeps_native_workspace_boundaries_and_rejects_stale_selection() {
    let groups = vec![
        group(&["codex", "siwc-one"], "codex"),
        group(&["bps", "siwc-two"], "bps"),
    ];
    let mut identities = BTreeMap::from([
        (
            "codex".into(),
            identity(OAuthClientKind::Codex, "workspace", "user"),
        ),
        (
            "bps".into(),
            identity(OAuthClientKind::ExcelBps, "other-workspace", "user"),
        ),
        (
            "siwc-one".into(),
            identity(OAuthClientKind::Siwc, "registration-one", "subject-one"),
        ),
        (
            "siwc-two".into(),
            identity(OAuthClientKind::Siwc, "registration-two", "subject-two"),
        ),
    ]);
    assert!(associate_with(&groups, "codex", "bps", &identities).is_err());
    identities.get_mut("bps").unwrap().provider_account_id = Some("workspace".into());
    let merged = associate_with(&groups, "codex", "bps", &identities).unwrap();
    assert_eq!(merged.account_ids, ["codex", "siwc-one", "bps", "siwc-two"]);
    assert!(associate_with(&groups, "siwc-one", "bps", &identities).is_err());
}

#[test]
fn pool_retargeting_keeps_weight_capacity_and_unrelated_members() {
    use crate::{PoolRoutingMember, PoolRoutingMode};

    let member = |kind, id: &str, weight, max_concurrency| PoolRoutingMember {
        kind,
        id: id.into(),
        weight,
        max_concurrency,
        requests_per_minute: 0,
    };
    let original = PoolRoutingPolicy {
        mode: PoolRoutingMode::WeightedRoundRobin,
        members: vec![
            member(PoolMemberKind::Source, "codex", 3, 4),
            member(PoolMemberKind::Account, "codex", 7, 2),
            member(PoolMemberKind::Account, "bps", 99, 8),
            member(PoolMemberKind::Account, "unrelated", 5, 6),
        ],
        ..Default::default()
    };
    let mut policy = original.clone();
    group(&["codex", "siwc", "bps"], "bps").retarget_pool_routing(
        &mut policy,
        "codex",
        OAuthClientKind::ExcelBps,
    );
    assert_eq!(policy.mode, original.mode);
    assert_eq!(policy.version, original.version);
    assert_eq!(
        policy.members,
        [
            original.members[0].clone(),
            member(PoolMemberKind::Account, "bps", 7, 2),
            original.members[3].clone(),
        ]
    );
    group(&["codex", "siwc", "bps"], "codex").retarget_pool_routing(
        &mut policy,
        "bps",
        OAuthClientKind::Codex,
    );
    assert_eq!(
        policy.members,
        [original.members[0].clone(), original.members[3].clone()]
    );
}

#[test]
fn detaching_preserves_selection_and_never_assigns_notes_to_another_connection() {
    let mut groups = vec![AccountRouteGroup {
        notes_account_id: Some("codex".into()),
        ..group(&["codex", "siwc", "bps"], "bps")
    }];
    let original = groups.clone();
    for (selected, removed) in [("codex", "siwc"), ("bps", "bps"), ("bps", "missing")] {
        assert!(detach_account_route(&mut groups, selected, removed).is_err());
        assert_eq!(groups, original);
    }
    detach_account_route(&mut groups, "bps", "siwc").unwrap();
    assert_eq!(groups[0].notes_account_id.as_deref(), Some("codex"));
    detach_account_route(&mut groups, "bps", "codex").unwrap();
    assert!(groups.is_empty());

    let mut groups = original;
    detach_account_route(&mut groups, "bps", "codex").unwrap();
    assert_eq!(groups[0].notes_account_id, None);
    assert_eq!(groups[0].selected_account_id, "bps");
}
