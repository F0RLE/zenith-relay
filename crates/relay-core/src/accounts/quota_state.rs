use super::{
    AccountHealthState, ProviderAccountFailure, clear_false_upstream_block,
    provider_account_failure,
};
use crate::error_codes;
use crate::quota::{
    QuotaErrorState, QuotaNormalizationError, QuotaRefreshFailure, QuotaRefreshResult,
    QuotaSnapshot, QuotaTransition, QuotaWindowKind, Subscription,
};
use serde::Serialize;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum AccountQuotaOutcome {
    Skipped,
    Updated {
        transitions: Vec<QuotaTransition>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        exhaustion_transitions: Vec<QuotaTransition>,
    },
    Failed {
        code: String,
        retryable: bool,
    },
}

impl AccountQuotaOutcome {
    pub fn exhaustion_transitions(&self) -> &[QuotaTransition] {
        match self {
            Self::Updated {
                exhaustion_transitions,
                ..
            } => exhaustion_transitions,
            Self::Skipped | Self::Failed { .. } => &[],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountQuotaUpdate {
    pub quota: QuotaSnapshot,
    pub subscription: Subscription,
    pub health: AccountHealthState,
    pub last_error_code: Option<String>,
    pub validation_url: Option<String>,
    pub outcome: AccountQuotaOutcome,
}

pub fn reduce_account_quota(
    previous_quota: &QuotaSnapshot,
    previous_subscription: &Subscription,
    previous_health: AccountHealthState,
    previous_last_error_code: Option<&str>,
    refresh_result: Result<QuotaRefreshResult, QuotaRefreshFailure>,
    failure_observed_at_ms: u64,
) -> Result<AccountQuotaUpdate, QuotaNormalizationError> {
    match refresh_result {
        Ok(mut parsed_quota) => {
            parsed_quota
                .quota
                .preserve_subscription_metadata(previous_subscription);
            let (quota, subscription) = parsed_quota.quota.normalize(previous_quota)?;
            let transitions = [QuotaWindowKind::Primary, QuotaWindowKind::Secondary]
                .into_iter()
                .filter_map(|kind| {
                    quota
                        .window(kind)
                        .and_then(|window| window.full_transition_from(previous_quota.window(kind)))
                })
                .collect();
            let exhaustion_transitions = [QuotaWindowKind::Primary, QuotaWindowKind::Secondary]
                .into_iter()
                .filter_map(|kind| {
                    quota.window(kind).and_then(|window| {
                        window.exhaustion_transition_from(previous_quota.window(kind))
                    })
                })
                .collect();
            let health = if parsed_quota.allowed == Some(false)
                && parsed_quota.reported_limit_reached != Some(true)
            {
                AccountHealthState::Blocked
            } else {
                AccountHealthState::Healthy
            };
            let quota_owned_error = previous_last_error_code.is_some_and(|code| {
                code.starts_with("quota_")
                    || previous_quota
                        .error
                        .as_ref()
                        .is_some_and(|error| error.code == code)
            });
            let auth_owned_error = previous_last_error_code.is_some_and(is_auth_owned_error);
            let mut recovered_health = previous_health;
            let mut recovered_code = previous_last_error_code.map(str::to_string);
            let cleared_false_block =
                clear_false_upstream_block(&mut recovered_health, &mut recovered_code);
            let (health, last_error_code) = if health == AccountHealthState::Blocked {
                (health, Some(error_codes::QUOTA_FORBIDDEN.to_string()))
            } else if cleared_false_block {
                (recovered_health, recovered_code)
            } else if previous_last_error_code.is_some() && !quota_owned_error && !auth_owned_error
            {
                (
                    previous_health,
                    previous_last_error_code.map(str::to_string),
                )
            } else {
                (health, None)
            };
            Ok(AccountQuotaUpdate {
                quota,
                subscription: subscription.unwrap_or_else(|| previous_subscription.clone()),
                health,
                last_error_code,
                validation_url: None,
                outcome: AccountQuotaOutcome::Updated {
                    transitions,
                    exhaustion_transitions,
                },
            })
        }
        Err(failure) => {
            let mut quota = previous_quota.clone();
            quota.error = Some(QuotaErrorState::new(&failure.code, failure_observed_at_ms));
            let (health, last_error_code) = match provider_account_failure(&failure.code) {
                Some(ProviderAccountFailure::Authentication) => {
                    (AccountHealthState::Unhealthy, Some(failure.code.clone()))
                }
                Some(ProviderAccountFailure::Blocked) => {
                    (AccountHealthState::Blocked, Some(failure.code.clone()))
                }
                None if failure.http_status() == Some(401) => {
                    (AccountHealthState::Unhealthy, Some(failure.code.clone()))
                }
                None if failure.code == error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED => {
                    (AccountHealthState::Degraded, Some(failure.code.clone()))
                }
                None => (
                    previous_health,
                    previous_last_error_code.map(str::to_string),
                ),
            };
            Ok(AccountQuotaUpdate {
                quota,
                subscription: previous_subscription.clone(),
                health,
                last_error_code,
                validation_url: failure.validation_url().map(str::to_owned),
                outcome: AccountQuotaOutcome::Failed {
                    code: failure.code,
                    retryable: failure.retryable,
                },
            })
        }
    }
}

pub(super) fn is_auth_owned_error(code: &str) -> bool {
    matches!(
        provider_account_failure(code),
        Some(ProviderAccountFailure::Authentication)
    ) || matches!(
        code,
        "credential_access_expiry_failed"
            | error_codes::ACCOUNT_AUTH
            | error_codes::UPSTREAM_UNAUTHORIZED
            | error_codes::QUOTA_UNAUTHORIZED
    ) || code.starts_with("auth_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CandidateQuota, providers::chatgpt::parse_codex_usage, quota::SubscriptionInput};

    fn subscription() -> Subscription {
        Subscription::normalize(SubscriptionInput {
            plan_type: Some("plus".into()),
            active_until_ms: Some(10_000),
            forbidden: false,
            observed_at_ms: 1,
        })
    }

    #[test]
    fn parser_reducer_and_routing_quota_form_one_pipeline() {
        let parsed_quota = parse_codex_usage(
            br#"{
                "plan_type":"plus",
                "rate_limit":{"allowed":true,"primary_window":{"used_percent":20}}
            }"#,
            2_000,
        )
        .unwrap();
        let update = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Unknown,
            None,
            Ok(parsed_quota),
            2_000,
        )
        .unwrap();

        assert_eq!(update.health, AccountHealthState::Healthy);
        assert_eq!(update.subscription.active_until_ms, Some(10_000));
        assert_eq!(
            CandidateQuota::from_snapshot(&update.quota, 2_000, 60_000),
            CandidateQuota::Available(8_000)
        );
    }

    #[test]
    fn failures_preserve_last_good_quota_and_only_terminal_auth_changes_health() {
        let prior_quota_state = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Unknown,
            None,
            Ok(parse_codex_usage(
                br#"{"rate_limit":{"primary_window":{"used_percent":40}}}"#,
                10,
            )
            .unwrap()),
            10,
        )
        .unwrap();
        let transient = reduce_account_quota(
            &prior_quota_state.quota,
            &prior_quota_state.subscription,
            prior_quota_state.health,
            prior_quota_state.last_error_code.as_deref(),
            Err(QuotaRefreshFailure::new("quota_transport", true)),
            20,
        )
        .unwrap();
        assert_eq!(transient.quota.primary, prior_quota_state.quota.primary);
        assert_eq!(transient.health, AccountHealthState::Healthy);
        assert_eq!(transient.last_error_code, None);

        let unauthorized = reduce_account_quota(
            &transient.quota,
            &transient.subscription,
            transient.health,
            transient.last_error_code.as_deref(),
            Err(crate::quota::classify_quota_http_failure(
                401,
                br#"{"detail":{"code":"future_auth_error"}}"#,
            )),
            30,
        )
        .unwrap();
        assert_eq!(unauthorized.health, AccountHealthState::Unhealthy);
        assert_eq!(
            unauthorized.last_error_code.as_deref(),
            Some("future_auth_error")
        );
    }

    #[test]
    fn successful_quota_refresh_only_clears_quota_owned_errors() {
        let parse_quota = || {
            parse_codex_usage(
                br#"{"rate_limit":{"primary_window":{"used_percent":20}}}"#,
                20,
            )
            .unwrap()
        };
        let runtime_failure = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Degraded,
            Some("upstream_rate_limited"),
            Ok(parse_quota()),
            20,
        )
        .unwrap();
        assert_eq!(runtime_failure.health, AccountHealthState::Degraded);
        assert_eq!(
            runtime_failure.last_error_code.as_deref(),
            Some("upstream_rate_limited")
        );

        let previous_quota = QuotaSnapshot {
            error: Some(QuotaErrorState::new("token_invalidated", 10)),
            ..QuotaSnapshot::default()
        };
        let recovered = reduce_account_quota(
            &previous_quota,
            &subscription(),
            AccountHealthState::Unhealthy,
            Some("token_invalidated"),
            Ok(parse_quota()),
            20,
        )
        .unwrap();
        assert_eq!(recovered.health, AccountHealthState::Healthy);
        assert_eq!(recovered.last_error_code, None);
    }

    #[test]
    fn successful_quota_refresh_clears_stale_auth_error_after_recovery() {
        let recovered = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Unhealthy,
            Some("invalid_grant"),
            Ok(parse_codex_usage(
                br#"{"rate_limit":{"primary_window":{"used_percent":20}}}"#,
                20,
            )
            .unwrap()),
            20,
        )
        .unwrap();

        assert_eq!(recovered.health, AccountHealthState::Healthy);
        assert_eq!(recovered.last_error_code, None);
    }

    #[test]
    fn repeated_exhaustion_in_the_same_week_emits_one_transition() {
        let prior_quota_state = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Unknown,
            None,
            Ok(parse_codex_usage(
                br#"{"rate_limit":{"secondary_window":{"used_percent":50,"limit_window_seconds":604800,"reset_at":1700000600}}}"#,
                1_000,
            )
            .unwrap()),
            1_000,
        )
        .unwrap();
        let exhausted = reduce_account_quota(
            &prior_quota_state.quota,
            &prior_quota_state.subscription,
            prior_quota_state.health,
            prior_quota_state.last_error_code.as_deref(),
            Ok(parse_codex_usage(
                br#"{"rate_limit":{"secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_at":1700000600}}}"#,
                2_000,
            )
            .unwrap()),
            2_000,
        )
        .unwrap();
        assert_eq!(exhausted.outcome.exhaustion_transitions().len(), 1);
        assert_eq!(
            exhausted.outcome.exhaustion_transitions()[0].window_kind,
            QuotaWindowKind::Secondary
        );
        let repeated = reduce_account_quota(
            &exhausted.quota,
            &exhausted.subscription,
            exhausted.health,
            exhausted.last_error_code.as_deref(),
            Ok(parse_codex_usage(
                br#"{"rate_limit":{"secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_at":1700000600}}}"#,
                3_000,
            )
            .unwrap()),
            3_000,
        )
        .unwrap();
        assert!(repeated.outcome.exhaustion_transitions().is_empty());
    }

    #[test]
    fn successful_quota_refresh_clears_only_a_false_upstream_forbidden_block() {
        let parse_quota = || {
            parse_codex_usage(
                br#"{"rate_limit":{"primary_window":{"used_percent":20}}}"#,
                20,
            )
            .unwrap()
        };
        let cleared = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Blocked,
            Some("upstream_forbidden"),
            Ok(parse_quota()),
            20,
        )
        .unwrap();
        assert_eq!(cleared.health, AccountHealthState::Healthy);
        assert_eq!(cleared.last_error_code, None);

        let kept = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Blocked,
            Some("deactivated_workspace"),
            Ok(parse_quota()),
            20,
        )
        .unwrap();
        assert_eq!(kept.health, AccountHealthState::Blocked);
        assert_eq!(
            kept.last_error_code.as_deref(),
            Some("deactivated_workspace")
        );

        let mut denied = parse_quota();
        denied.allowed = Some(false);
        denied.reported_limit_reached = Some(false);
        let replaced = reduce_account_quota(
            &QuotaSnapshot::default(),
            &subscription(),
            AccountHealthState::Blocked,
            Some("upstream_forbidden"),
            Ok(denied),
            20,
        )
        .unwrap();
        assert_eq!(replaced.health, AccountHealthState::Blocked);
        assert_eq!(
            replaced.last_error_code.as_deref(),
            Some(error_codes::QUOTA_FORBIDDEN)
        );
    }
}
