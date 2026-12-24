//! Reset attempt outcome and opt-in diagnostics.
use super::{AccountQuotaOutcome, AccountQuotaRefreshResponse};
use crate::diagnostics::{DebugSession, hash_identifier, record_operation};
use reqwest::StatusCode;
use std::sync::Mutex;
use uuid::Uuid;
use zenith_relay_core::{
    automations::WakeOutcome, poison::mutex,
    providers::chatgpt::connector::reset_credits::workflow::definitely_rejected,
    quota::QuotaSnapshot,
};

#[derive(Default)]
pub(crate) struct ResetDispatch {
    pub(crate) fingerprint: Option<String>,
    pub(crate) rule_ids: Vec<String>,
}

struct ResetPost {
    dispatch: ResetDispatch,
    status: Option<StatusCode>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResetPostEvidence {
    NotSent,
    Rejected,
    NeedsVerification,
}

impl ResetPostEvidence {
    pub(crate) fn weekly_outcome(self, verified_recovery: bool) -> Option<WakeOutcome> {
        match self {
            Self::NotSent => None,
            Self::Rejected => Some(WakeOutcome::Failed),
            Self::NeedsVerification if verified_recovery => Some(WakeOutcome::Confirmed),
            Self::NeedsVerification => Some(WakeOutcome::Unconfirmed),
        }
    }
}

pub(crate) enum ResetOrigin<'a> {
    Manual(&'a QuotaSnapshot),
    WeeklyReserve(&'a QuotaSnapshot),
    WeeklyThreshold(&'a QuotaSnapshot),
}

pub(crate) struct ResetAttempt<'a> {
    pub(super) request_id: String,
    debug: Option<DebugSession>,
    origin: ResetOrigin<'a>,
    post: Mutex<Option<ResetPost>>,
}

impl<'a> ResetAttempt<'a> {
    pub(crate) fn new(origin: ResetOrigin<'a>) -> Self {
        Self {
            request_id: Uuid::new_v4().to_string(),
            debug: DebugSession::capture(),
            origin,
            post: Mutex::new(None),
        }
    }

    pub(super) fn record_dispatch(&self, account_id: &str, dispatch: ResetDispatch) {
        *mutex(&self.post) = Some(ResetPost {
            dispatch,
            status: None,
        });
        let quota = match self.origin {
            ResetOrigin::Manual(quota)
            | ResetOrigin::WeeklyReserve(quota)
            | ResetOrigin::WeeklyThreshold(quota) => quota,
        };
        self.record(account_id, "post_started", Some(quota), None);
    }

    pub(super) fn record_post_result(&self, account_id: &str, status: Option<StatusCode>) {
        if let Some(post) = mutex(&self.post).as_mut() {
            post.status = status;
        }
        let stage = match status {
            Some(status) if status.is_success() => "provider_accepted",
            Some(_) => "provider_non_success",
            None => "post_unconfirmed",
        };
        self.record(account_id, stage, None, status);
    }

    pub(crate) fn post_evidence(&self) -> ResetPostEvidence {
        match mutex(&self.post).as_ref() {
            None => ResetPostEvidence::NotSent,
            Some(post) if post.status.is_some_and(definitely_rejected) => {
                ResetPostEvidence::Rejected
            }
            Some(_) => ResetPostEvidence::NeedsVerification,
        }
    }

    pub(super) fn dispatch_fingerprint(&self) -> Option<String> {
        mutex(&self.post).as_ref()?.dispatch.fingerprint.clone()
    }

    pub(crate) fn dispatched_rule_ids(&self) -> Vec<String> {
        mutex(&self.post)
            .as_ref()
            .map_or_else(Vec::new, |post| post.dispatch.rule_ids.clone())
    }

    pub(crate) fn record_verification(
        &self,
        account_id: &str,
        response: Option<&AccountQuotaRefreshResponse>,
    ) {
        let quota = response
            .filter(|response| matches!(response.quota, AccountQuotaOutcome::Updated { .. }))
            .map(|response| &response.account.account.quota);
        let stage = if quota.is_some() {
            "quota_observed_after"
        } else {
            "quota_unverified"
        };
        self.record(account_id, stage, quota, None);
    }

    fn record(
        &self,
        account_id: &str,
        stage: &str,
        quota: Option<&QuotaSnapshot>,
        status: Option<StatusCode>,
    ) {
        if !self.debug.is_some_and(DebugSession::is_current) {
            return;
        }
        let mode = match self.origin {
            ResetOrigin::Manual(_) => "manual",
            ResetOrigin::WeeklyReserve(_) => "weekly_reserve",
            ResetOrigin::WeeklyThreshold(_) => "weekly_threshold",
        };
        let mut details = vec![
            ("account", hash_identifier(account_id)),
            ("attempt", hash_identifier(&self.request_id)),
            ("mode", mode.into()),
        ];
        if let Some(quota) = quota {
            let values = [
                (
                    "primary_remaining_bp",
                    quota
                        .primary
                        .as_ref()
                        .and_then(|w| w.available_basis_points)
                        .map(u64::from),
                ),
                (
                    "secondary_remaining_bp",
                    quota
                        .secondary
                        .as_ref()
                        .and_then(|w| w.available_basis_points)
                        .map(u64::from),
                ),
                (
                    "secondary_window_minutes",
                    quota
                        .secondary
                        .as_ref()
                        .and_then(|w| w.window_minutes)
                        .map(u64::from),
                ),
                (
                    "secondary_reset_at_ms",
                    quota.secondary.as_ref().and_then(|w| w.reset_at_ms),
                ),
                (
                    "observed_reset_credits",
                    quota.reset_credits_available.map(u64::from),
                ),
            ];
            for (key, value) in values {
                if let Some(value) = value {
                    details.push((key, value.to_string()));
                }
            }
        }
        if let Some(status) = status {
            details.push(("http_status", status.as_u16().to_string()));
        }
        record_operation("reset-credit", stage, &details);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_history_requires_a_post_and_confirmation_requires_recovery() {
        let quota = QuotaSnapshot::default();
        let attempt = ResetAttempt::new(ResetOrigin::WeeklyReserve(&quota));
        assert_eq!(attempt.post_evidence(), ResetPostEvidence::NotSent);
        assert_eq!(attempt.post_evidence().weekly_outcome(false), None);

        attempt.record_dispatch("synthetic", ResetDispatch::default());
        assert_eq!(
            attempt.post_evidence(),
            ResetPostEvidence::NeedsVerification
        );
        for status in [Some(StatusCode::OK), Some(StatusCode::CONFLICT), None] {
            attempt.record_post_result("synthetic", status);
            let evidence = attempt.post_evidence();
            assert_eq!(evidence, ResetPostEvidence::NeedsVerification);
            assert_eq!(
                evidence.weekly_outcome(false),
                Some(WakeOutcome::Unconfirmed)
            );
            assert_eq!(evidence.weekly_outcome(true), Some(WakeOutcome::Confirmed));
        }
        attempt.record_post_result("synthetic", Some(StatusCode::FORBIDDEN));
        assert_eq!(attempt.post_evidence(), ResetPostEvidence::Rejected);
        assert_eq!(
            attempt.post_evidence().weekly_outcome(false),
            Some(WakeOutcome::Failed)
        );
    }
}
