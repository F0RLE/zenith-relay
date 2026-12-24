use super::*;
use crate::quota::{QuotaWindow, QuotaWindowInput, ResetTime, SupplementalQuotaWindow};

#[test]
fn quota_limit_confirmation_is_explicit_for_existing_caps() {
    use QuotaEditPolicy::{AllowExistingAdjustment, RequireFreshEvidence};
    for policy in [AllowExistingAdjustment, RequireFreshEvidence] {
        assert!(policy.needs_confirmation(10_000, 7_000, false));
        assert!(policy.needs_confirmation(7_000, 6_000, true));
        assert!(!policy.needs_confirmation(7_000, 10_000, true));
        assert!(!policy.needs_confirmation(7_000, 7_000, true));
    }
    assert!(!AllowExistingAdjustment.needs_confirmation(7_000, 6_000, false));
    assert!(RequireFreshEvidence.needs_confirmation(7_000, 6_000, false));
}

fn window(kind: QuotaWindowKind, minutes: u32, remaining: Option<f64>) -> QuotaWindow {
    QuotaWindow::normalize(
        QuotaWindowInput {
            kind,
            available_percent: remaining,
            explicitly_full: None,
            reset: Some(ResetTime::AbsoluteUnixMilliseconds(2_000)),
            window_minutes: Some(minutes),
            provider_cycle_id: None,
            observed_at_ms: 1_000,
        },
        None,
    )
    .unwrap()
}

#[test]
fn quota_limit_controls_only_use_unique_standard_windows_with_fresh_counters() {
    let mut snapshot = QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, 10_080, Some(0.0))),
        secondary: Some(window(QuotaWindowKind::Secondary, 300, None)),
        supplemental: vec![SupplementalQuotaWindow {
            id: "feature".into(),
            label: "Feature".into(),
            service_tier: None,
            window: window(QuotaWindowKind::Primary, 300, Some(99.0)),
        }],
        ..Default::default()
    };
    let settings = AccountQuotaLimits::default();
    let evidence = AccountQuotaEvidence::from_snapshot(&snapshot);
    let controls = settings.controls(evidence, true, 1_200, 500);
    assert_eq!(controls.len(), 1);
    assert_eq!(controls[0].window, AccountQuotaWindow::Week);
    assert_eq!(controls[0].slot, Some(QuotaWindowKind::Primary));
    assert_eq!(controls[0].confirmed_until_ms, Some(1_501));
    assert!(settings.controls(evidence, true, 999, 500).is_empty());
    assert!(settings.controls(evidence, true, 1_501, 500).is_empty());
    assert!(settings.controls(evidence, true, 2_000, 5_000).is_empty());

    snapshot.secondary = Some(window(QuotaWindowKind::Secondary, 10_080, Some(99.0)));
    let ambiguous = AccountQuotaEvidence::from_snapshot(&snapshot);
    assert!(settings.controls(ambiguous, true, 1_200, 500).is_empty());
}

#[test]
fn quota_limit_blocks_at_exact_threshold_and_clears_only_one_window() {
    let mut settings = AccountQuotaLimits::default();
    let five_hours = AccountQuotaWindow::FiveHours;
    let week = AccountQuotaWindow::Week;
    assert!(settings.set_basis_points(five_hours, 4_251).is_err());
    assert!(settings.set_basis_points(five_hours, 10_010).is_err());
    settings.set_basis_points(five_hours, 4_250).unwrap();
    settings.set_basis_points(week, 5_000).unwrap();
    let mut snapshot = QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, 300, Some(57.51))),
        secondary: Some(window(QuotaWindowKind::Secondary, 10_080, Some(50.01))),
        provider_credits_available: true,
        provider_credits_unlimited: true,
        ..Default::default()
    };
    assert!(!settings.blocks(AccountQuotaEvidence::from_snapshot(&snapshot), 1_200, 500));
    snapshot.primary.as_mut().unwrap().available_basis_points = Some(5_750);
    assert!(settings.blocks(AccountQuotaEvidence::from_snapshot(&snapshot), 1_200, 500));
    settings.set_basis_points(five_hours, 10_000).unwrap();
    assert!(!settings.blocks(AccountQuotaEvidence::from_snapshot(&snapshot), 1_200, 500));
    snapshot.secondary.as_mut().unwrap().available_basis_points = Some(5_000);
    assert!(settings.blocks(AccountQuotaEvidence::from_snapshot(&snapshot), 1_200, 500));

    let evidence = AccountQuotaEvidence::default();
    assert!(settings.blocks(evidence, 2_000, 500));
    let retained = settings.controls(evidence, false, 2_000, 500);
    assert_eq!(retained[0].basis_points, 5_000);
    assert_eq!(retained[0].confirmed_until_ms, None);
    settings.set_basis_points(week, 10_000).unwrap();
    assert!(!settings.blocks(evidence, 2_000, 500));
    assert!(settings.is_unlimited());
}

#[test]
fn conservative_upper_bound_keeps_stricter_limits_and_bounds_unlimited_windows() {
    let five_hours = AccountQuotaWindow::FiveHours;
    let week = AccountQuotaWindow::Week;
    let mut strict = AccountQuotaLimits::default();
    strict.set_basis_points(five_hours, 5_000).unwrap();
    let bounded = strict.with_upper_bound(CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS);
    assert_eq!(bounded.basis_points(five_hours), 5_000);
    assert_eq!(
        bounded.basis_points(week),
        CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS
    );
    let unlimited =
        AccountQuotaLimits::default().with_upper_bound(CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS);
    assert_eq!(
        unlimited.basis_points(five_hours),
        CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS
    );
    assert_eq!(
        unlimited.basis_points(week),
        CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS
    );
    assert!(!unlimited.is_unlimited());
    assert!(
        AccountQuotaLimits::default()
            .with_upper_bound(FULL_QUOTA_BASIS_POINTS)
            .is_unlimited()
    );
}

#[test]
fn quota_limit_update_checks_the_expected_window_and_only_changes_that_window() {
    use AccountQuotaLimitUpdateError::{Changed, Invalid};
    let five_hours = AccountQuotaWindow::FiveHours;
    let week = AccountQuotaWindow::Week;
    let mut settings = AccountQuotaLimits::default();
    settings.set_basis_points(five_hours, 4_250).unwrap();
    settings.set_basis_points(week, 6_000).unwrap();

    assert_eq!(settings.checked_update(week, 6_000, 6_000), Ok(None));
    assert_eq!(settings.checked_update(week, 4_250, 6_001), Err(Changed));
    assert!(matches!(
        settings.checked_update(week, 6_000, 6_001),
        Err(Invalid(_))
    ));
    assert!(matches!(
        settings.checked_update(week, 6_000, 10_010),
        Err(Invalid(_))
    ));
    let next = settings
        .checked_update(week, 6_000, FULL_QUOTA_BASIS_POINTS)
        .unwrap()
        .unwrap();
    assert_eq!(next.basis_points(week), FULL_QUOTA_BASIS_POINTS);
    assert_eq!(next.basis_points(five_hours), 4_250);
    assert_eq!(settings.basis_points(week), 6_000);
}

#[test]
fn quota_limits_resolve_a_single_current_reader_only_without_own_quota() {
    let week = AccountQuotaEvidence::from_snapshot(&QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, 10_080, Some(75.0))),
        ..Default::default()
    });
    let short = AccountQuotaEvidence::from_snapshot(&QuotaSnapshot {
        secondary: Some(window(QuotaWindowKind::Secondary, 300, Some(60.0))),
        ..Default::default()
    });
    let readers = [
        LinkedAccountQuotaEvidence {
            source_account_id: "codex".into(),
            windows: week,
            authoritative: false,
        },
        LinkedAccountQuotaEvidence {
            source_account_id: "excel".into(),
            windows: short.with_source_expiry(1_300),
            authoritative: true,
        },
    ];
    let unknown = AccountQuotaEvidence::default();
    let (windows, source) = unknown.resolve_for_limits(&readers, 1_200, 500);
    assert_eq!(source, Some(&readers[1]));
    assert_eq!(windows, readers[1].windows);
    assert!(windows.reading(AccountQuotaWindow::Week).is_none());

    let (windows, source) = unknown.resolve_for_limits(&readers, 1_300, 500);
    assert_eq!(source, Some(&readers[0]));
    assert_eq!(windows, week);
    assert_eq!(
        unknown.resolve_for_limits(&readers, 1_501, 500),
        (unknown, None)
    );

    let reported_limit = AccountQuotaEvidence::from_snapshot(&QuotaSnapshot {
        limit_reached: true,
        ..Default::default()
    });
    assert_eq!(
        reported_limit.resolve_for_limits(&readers, 1_200, 500),
        (reported_limit, None),
    );
}
