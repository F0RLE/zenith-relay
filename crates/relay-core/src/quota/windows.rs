use serde::{Deserialize, Serialize};
use std::fmt;

const DEFAULT_FULL_THRESHOLD_BASIS_POINTS: u16 = 9_950;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum ResetTime {
    AbsoluteUnixSeconds(u64),
    AbsoluteUnixMilliseconds(u64),
    RelativeSeconds(u64),
}

impl ResetTime {
    pub fn normalize_ms(self, observed_at_ms: u64) -> u64 {
        match self {
            Self::AbsoluteUnixSeconds(seconds) => seconds.saturating_mul(1_000),
            Self::AbsoluteUnixMilliseconds(milliseconds) => milliseconds,
            Self::RelativeSeconds(seconds) => {
                observed_at_ms.saturating_add(seconds.saturating_mul(1_000))
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindowInput {
    pub kind: QuotaWindowKind,
    pub available_percent: Option<f64>,
    pub explicitly_full: Option<bool>,
    pub reset: Option<ResetTime>,
    pub window_minutes: Option<u32>,
    pub provider_cycle_id: Option<String>,
    pub observed_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub kind: QuotaWindowKind,
    #[serde(default)]
    pub provider_cycle_id: Option<String>,
    #[serde(default)]
    pub window_start_ms: Option<u64>,
    pub available_basis_points: Option<u16>,
    pub explicitly_full: Option<bool>,
    pub reset_at_ms: Option<u64>,
    pub window_minutes: Option<u32>,
    pub observed_at_ms: u64,
    pub full_transition_fingerprint: Option<String>,
    #[serde(default)]
    pub exhaustion_transition_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SupplementalQuotaWindow {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<crate::DefaultServiceTier>,
    pub window: QuotaWindow,
}

mod normalize;
mod snapshot;
mod subscription;

pub use snapshot::{QuotaErrorState, QuotaSnapshot};
pub(crate) use subscription::normalize_subscription_plan;
pub use subscription::{
    Subscription, SubscriptionInput, SubscriptionStatus, reported_subscription_plan,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaTransition {
    pub window_kind: QuotaWindowKind,
    pub fingerprint: String,
    pub transitioned_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuotaNormalizationError {
    InvalidPercentage,
    MismatchedWindowKind,
    InvalidSupplementalWindow,
}

impl fmt::Display for QuotaNormalizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPercentage => {
                formatter.write_str("quota percentage must be between 0 and 100")
            }
            Self::MismatchedWindowKind => {
                formatter.write_str("quota window kind does not match its slot")
            }
            Self::InvalidSupplementalWindow => {
                formatter.write_str("supplemental quota window is invalid")
            }
        }
    }
}

impl std::error::Error for QuotaNormalizationError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: QuotaWindowKind, percent: f64, observed_at_ms: u64) -> QuotaWindowInput {
        QuotaWindowInput {
            kind,
            available_percent: Some(percent),
            explicitly_full: None,
            reset: Some(ResetTime::RelativeSeconds(60)),
            window_minutes: Some(300),
            provider_cycle_id: None,
            observed_at_ms,
        }
    }

    #[test]
    fn rounding_does_not_invent_exhaustion_or_exactly_full_quota() {
        let secondary = QuotaWindowKind::Secondary;
        let partial = QuotaWindow::normalize(input(secondary, 0.001, 1_000), None).unwrap();
        assert_eq!(partial.available_basis_points, Some(1));
        assert!(!partial.is_exhausted());
        assert!(partial.exhaustion_transition().is_none());

        let exhausted =
            QuotaWindow::normalize(input(secondary, 0.0, 2_000), Some(&partial)).unwrap();
        assert_eq!(exhausted.available_basis_points, Some(0));
        assert!(
            exhausted
                .exhaustion_transition_from(Some(&partial))
                .is_some()
        );

        let near_full = QuotaWindow::normalize(input(secondary, 99.999, 3_000), None).unwrap();
        assert_eq!(near_full.available_basis_points, Some(9_999));
        let full = QuotaWindow::normalize(input(secondary, 100.0, 4_000), None).unwrap();
        assert_eq!(full.available_basis_points, Some(10_000));
    }

    #[test]
    fn full_transition_and_fingerprint_survive_restart() {
        let prior_window =
            QuotaWindow::normalize(input(QuotaWindowKind::Primary, 40.0, 1_000), None).unwrap();
        assert_eq!(prior_window.reset_at_ms, Some(61_000));
        let full = QuotaWindow::normalize(
            input(QuotaWindowKind::Primary, 99.5, 2_000),
            Some(&prior_window),
        )
        .unwrap();
        let transition = full.full_transition_from(Some(&prior_window)).unwrap();
        assert_eq!(transition.window_kind, QuotaWindowKind::Primary);

        let serialized = serde_json::to_string(&full).unwrap();
        let restored: QuotaWindow = serde_json::from_str(&serialized).unwrap();
        let still_full = QuotaWindow::normalize(
            input(QuotaWindowKind::Primary, 100.0, 3_000),
            Some(&restored),
        )
        .unwrap();
        assert_eq!(
            still_full.full_transition_fingerprint,
            full.full_transition_fingerprint
        );
        assert!(still_full.full_transition_from(Some(&restored)).is_none());

        let used = QuotaWindow::normalize(
            input(QuotaWindowKind::Primary, 20.0, 4_000),
            Some(&still_full),
        )
        .unwrap();
        let next_full =
            QuotaWindow::normalize(input(QuotaWindowKind::Primary, 100.0, 5_000), Some(&used))
                .unwrap();
        assert_ne!(
            next_full.full_transition_fingerprint,
            full.full_transition_fingerprint
        );
    }

    #[test]
    fn full_quota_gets_a_new_cycle_after_its_previous_reset_deadline() {
        let first =
            QuotaWindow::normalize(input(QuotaWindowKind::Primary, 100.0, 1_000), None).unwrap();
        let refreshed =
            QuotaWindow::normalize(input(QuotaWindowKind::Primary, 100.0, 2_000), Some(&first))
                .unwrap();
        assert_eq!(
            first.full_transition_fingerprint,
            refreshed.full_transition_fingerprint
        );
        assert!(refreshed.full_transition_from(Some(&first)).is_none());

        // A tiny wake can leave the rounded quota at 100%. The next real
        // reset must still start a distinct cycle, not suppress it forever.
        let next = QuotaWindow::normalize(
            input(QuotaWindowKind::Primary, 100.0, 62_000),
            Some(&refreshed),
        )
        .unwrap();
        assert_ne!(
            refreshed.full_transition_fingerprint,
            next.full_transition_fingerprint
        );
        assert!(next.full_transition_from(Some(&refreshed)).is_some());
    }

    #[test]
    fn full_quota_keeps_its_cycle_when_reset_evidence_is_missing() {
        let first =
            QuotaWindow::normalize(input(QuotaWindowKind::Primary, 100.0, 1_000), None).unwrap();
        let mut unknown_reset = input(QuotaWindowKind::Primary, 100.0, 62_000);
        unknown_reset.reset = None;
        let refreshed = QuotaWindow::normalize(unknown_reset, Some(&first)).unwrap();
        assert_eq!(
            first.full_transition_fingerprint,
            refreshed.full_transition_fingerprint
        );
        assert!(refreshed.full_transition_from(Some(&first)).is_none());
    }

    #[test]
    fn starting_an_idle_full_quota_preserves_the_cycle_until_its_running_timer_expires() {
        let mut idle_input = input(QuotaWindowKind::Primary, 100.0, 1_000);
        idle_input.reset = Some(ResetTime::RelativeSeconds(0));
        let idle = QuotaWindow::normalize(idle_input, None).unwrap();
        let running =
            QuotaWindow::normalize(input(QuotaWindowKind::Primary, 100.0, 2_000), Some(&idle))
                .unwrap();
        assert_eq!(
            idle.full_transition_fingerprint,
            running.full_transition_fingerprint
        );
        assert!(running.full_transition_from(Some(&idle)).is_none());

        let deadline = running.reset_at_ms.unwrap();
        let mut next_input = input(QuotaWindowKind::Primary, 100.0, deadline + 1_000);
        next_input.reset = Some(ResetTime::RelativeSeconds(0));
        let next = QuotaWindow::normalize(next_input, Some(&running)).unwrap();
        assert!(next.full_transition_from(Some(&running)).is_some());
    }

    #[test]
    fn full_quota_respects_an_explicit_provider_cycle_change() {
        let mut previous_input = input(QuotaWindowKind::Primary, 100.0, 1_000);
        previous_input.provider_cycle_id = Some("provider-cycle-1".into());
        let previous = QuotaWindow::normalize(previous_input, None).unwrap();
        let mut next_input = input(QuotaWindowKind::Primary, 100.0, 2_000);
        next_input.provider_cycle_id = Some("provider-cycle-2".into());
        let next = QuotaWindow::normalize(next_input, Some(&previous)).unwrap();
        assert_ne!(
            previous.full_transition_fingerprint,
            next.full_transition_fingerprint
        );
        assert!(next.full_transition_from(Some(&previous)).is_some());
    }

    #[test]
    fn exhaustion_transition_is_emitted_once_and_survives_refreshes() {
        let available =
            QuotaWindow::normalize(input(QuotaWindowKind::Secondary, 25.0, 1_000), None).unwrap();
        let exhausted = QuotaWindow::normalize(
            input(QuotaWindowKind::Secondary, 0.0, 2_000),
            Some(&available),
        )
        .unwrap();
        let transition = exhausted
            .exhaustion_transition_from(Some(&available))
            .unwrap();
        assert_eq!(transition.window_kind, QuotaWindowKind::Secondary);
        let mut legacy = exhausted.clone();
        legacy.exhaustion_transition_fingerprint = None;
        assert_eq!(
            legacy.exhaustion_transition_from(Some(&available)),
            Some(transition.clone())
        );
        assert_eq!(legacy.exhaustion_transition(), Some(transition.clone()));
        let repeated = QuotaWindow::normalize(
            input(QuotaWindowKind::Secondary, 0.0, 3_000),
            Some(&exhausted),
        )
        .unwrap();
        assert_eq!(
            repeated.exhaustion_transition_fingerprint,
            exhausted.exhaustion_transition_fingerprint
        );
        assert!(
            repeated
                .exhaustion_transition_from(Some(&exhausted))
                .is_none()
        );
        let repeated_transition = repeated.exhaustion_transition().unwrap();
        assert_eq!(repeated_transition.fingerprint, transition.fingerprint);
        assert_eq!(
            repeated_transition.transitioned_at_ms,
            repeated.observed_at_ms
        );
    }

    #[test]
    fn repeated_weekly_exhaustion_rotates_only_after_a_proven_new_window() {
        const MINUTES: u32 = 7 * 24 * 60;
        const WEEK_MS: u64 = MINUTES as u64 * 60_000;
        let deadline = 2 * WEEK_MS;
        let reading = |observed, reset| QuotaWindowInput {
            reset: Some(ResetTime::AbsoluteUnixMilliseconds(reset)),
            window_minutes: Some(MINUTES),
            ..input(QuotaWindowKind::Secondary, 0.0, observed)
        };
        let baseline = QuotaWindow::normalize(reading(deadline - 60_000, deadline), None).unwrap();
        let persisted = serde_json::to_string(&baseline).unwrap();
        let baseline: QuotaWindow = serde_json::from_str(&persisted).unwrap();
        let after = deadline + 60_000;
        for mut observation in [
            reading(deadline - 1, deadline + 1),
            reading(after, deadline),
            reading(after, deadline + WEEK_MS - 1),
            reading(after, after + WEEK_MS + 1),
        ] {
            let current = QuotaWindow::normalize(observation.clone(), Some(&baseline)).unwrap();
            assert_eq!(
                current.exhaustion_transition_fingerprint,
                baseline.exhaustion_transition_fingerprint
            );
            assert!(
                current
                    .exhaustion_transition_from(Some(&baseline))
                    .is_none()
            );
            observation.window_minutes = None;
            let current = QuotaWindow::normalize(observation, Some(&baseline)).unwrap();
            assert_eq!(
                current.exhaustion_transition_fingerprint,
                baseline.exhaustion_transition_fingerprint
            );
        }
        let proven = reading(after, deadline + WEEK_MS);
        let mut conflicting = proven.clone();
        conflicting.explicitly_full = Some(true);
        let conflicting = QuotaWindow::normalize(conflicting, Some(&baseline)).unwrap();
        assert_eq!(
            conflicting.exhaustion_transition_fingerprint,
            baseline.exhaustion_transition_fingerprint
        );
        let next = QuotaWindow::normalize(proven, Some(&baseline)).unwrap();
        let new_edge = next.exhaustion_transition_from(Some(&baseline)).unwrap();
        assert_ne!(
            Some(new_edge.fingerprint),
            baseline.exhaustion_transition_fingerprint
        );
        let repeated =
            QuotaWindow::normalize(reading(after + 1, next.reset_at_ms.unwrap()), Some(&next))
                .unwrap();
        assert_eq!(
            repeated.exhaustion_transition_fingerprint,
            next.exhaustion_transition_fingerprint
        );
        assert!(repeated.exhaustion_transition_from(Some(&next)).is_none());
    }

    #[test]
    fn absolute_and_relative_reset_times_normalize_to_epoch_milliseconds() {
        assert_eq!(
            ResetTime::AbsoluteUnixSeconds(20).normalize_ms(1_000),
            20_000
        );
        assert_eq!(
            ResetTime::AbsoluteUnixMilliseconds(20).normalize_ms(1_000),
            20
        );
        assert_eq!(ResetTime::RelativeSeconds(20).normalize_ms(1_000), 21_000);
    }

    #[test]
    fn free_plan_detection_is_case_insensitive_and_keeps_paid_plans_distinct() {
        let subscription = |plan: &str| Subscription {
            plan_type: Some(plan.to_string()),
            ..Subscription::default()
        };
        assert!(subscription("Free").is_free_plan());
        assert!(subscription("chatgpt_free_tier").is_free_plan());
        assert!(!subscription("plus").is_free_plan());
        assert!(!Subscription::default().is_free_plan());
    }

    #[test]
    fn subscription_normalizes_known_openai_plan_aliases() {
        for (input, expected) in [
            ("chatgptplusplan", "plus"),
            ("ChatGPT Pro Plan", "pro"),
            ("chatgpt_business_plan", "business"),
            ("team", "business"),
            ("chatgpt_free_tier", "free"),
        ] {
            assert_eq!(normalize_subscription_plan(input), expected);
        }
    }
}
