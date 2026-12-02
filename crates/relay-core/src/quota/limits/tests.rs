use super::*;
use crate::quota::{QuotaWindow, QuotaWindowInput, ResetTime, SupplementalQuotaWindow};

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
