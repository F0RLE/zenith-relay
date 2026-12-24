use super::*;
use zenith_relay_core::{automations::WakeExecutionPolicy, quota::QuotaWindowKind};

fn settings(kind: Kind, accounts: Option<Vec<Uuid>>) -> Settings {
    Settings {
        enabled: true,
        kind,
        accounts,
        model: None,
        threshold_basis_points: None,
    }
}

#[test]
fn hosted_rule_input_keeps_its_explicit_model_and_selector_checks() {
    let mut input = settings(Kind::QuotaFull, None);
    input.model = Some(" fixture-model ".into());
    let task = input.task("countdown".into(), 1, 2).unwrap();
    assert_eq!(
        task.model_policy,
        WakeModelPolicy::Explicit("fixture-model".into())
    );
    assert_eq!(task.window_kinds, [QuotaWindowKind::Primary].into());
    assert_eq!(task.execution_policy, WakeExecutionPolicy::Automatic);
    for (kind, model) in [
        (Kind::Weekly, "fixture-model"),
        (Kind::QuotaFull, "fixture-*"),
    ] {
        let mut input = settings(kind, None);
        input.model = Some(model.into());
        assert!(input.task("invalid".into(), 1, 2).is_err());
    }
    let mut weekly = settings(Kind::Weekly, None);
    weekly.threshold_basis_points = Some(2_000);
    let task = weekly.task("weekly".into(), 1, 2).unwrap();
    assert_eq!(task.weekly_reset_remaining_basis_points, Some(2_000));
    assert_eq!(task.window_kinds, [QuotaWindowKind::Secondary].into());
    assert!(
        settings(Kind::QuotaFull, Some(vec![]))
            .task("empty".into(), 1, 2)
            .is_err()
    );
}

#[test]
fn trash_preserves_rules_and_reset_markers_but_purge_prunes_targets_once() {
    let removed = [Uuid::new_v4(), Uuid::new_v4()];
    let kept = Uuid::new_v4();
    let rule = |id: &str, accounts| {
        settings(Kind::QuotaFull, accounts)
            .task(id.into(), 1, 10)
            .unwrap()
    };
    let mut automations = Automations {
        tasks: vec![
            rule("emptied", Some(removed.to_vec())),
            rule("shared", Some([removed.as_slice(), &[kept]].concat())),
            rule("all", None),
        ],
        reset_markers: removed
            .into_iter()
            .chain([kept])
            .map(|id| (id.to_string(), "fixture-marker".into()))
            .collect(),
        ..Automations::default()
    };
    let before = automations.tasks.clone();
    automations.remove_accounts(&removed, false, 8);
    assert_eq!(automations.tasks, before);
    assert_eq!(automations.reset_markers.len(), 3);
    automations.remove_accounts(&removed, true, 9);
    assert_eq!(automations.tasks.len(), 2);
    let shared = &automations.tasks[0];
    assert_eq!(shared.id, "shared");
    assert_eq!(
        shared.account_selector,
        AccountSelector::AccountIds([kept.to_string()].into())
    );
    assert_eq!(shared.updated_at_ms, 11);
    assert_eq!(automations.tasks[1], before[2]);
    assert_eq!(
        automations.reset_markers.keys().collect::<Vec<_>>(),
        [&kept.to_string()]
    );
}

#[test]
fn purge_drops_preexisting_empty_selectors_but_trash_keeps_them() {
    let mut task = settings(Kind::QuotaFull, None)
        .task("legacy".into(), 1, 2)
        .unwrap();
    task.account_selector = AccountSelector::AccountIds(Default::default());
    let mut automations = Automations {
        tasks: vec![task],
        ..Automations::default()
    };
    let unrelated = [Uuid::new_v4()];
    automations.remove_accounts(&unrelated, false, 3);
    assert_eq!(automations.tasks.len(), 1);
    automations.remove_accounts(&unrelated, true, 4);
    assert!(automations.tasks.is_empty());
}
