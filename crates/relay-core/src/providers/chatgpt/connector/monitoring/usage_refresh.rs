use crate::{
    providers::chatgpt::subscription_refresh_due,
    quota::{QuotaSnapshot, Subscription},
    scheduler::refresh::{
        RefreshIdentity, RefreshKind, passive_quota_age_ms, quota_verification_delay,
        service::RefreshService,
    },
};

/// Compute before persisting a usage observation; schedule only after the
/// host has committed it under the original credential and membership fences.
#[derive(Default)]
pub struct QuotaRefreshHint {
    passive: Option<(u64, u64)>,
    remaining: Option<u16>,
    verify_after_ms: Option<u64>,
}

impl QuotaRefreshHint {
    pub fn from_usage(
        account_id: &str,
        previous: &QuotaSnapshot,
        merged: &QuotaSnapshot,
        subscription: &Subscription,
        successful_snapshot: Option<&QuotaSnapshot>,
        now_ms: u64,
    ) -> Self {
        if merged == previous {
            return Self::default();
        }
        // A rejection or a partial merge can require earlier verification,
        // but cannot postpone a full quota or subscription read.
        let passive = if successful_snapshot == Some(merged)
            && merged.updated_at_ms >= previous.updated_at_ms
            && !subscription_refresh_due(
                subscription.active_until_ms,
                subscription.updated_at_ms,
                now_ms,
            ) {
            passive_quota_age_ms(merged, now_ms).zip(merged.updated_at_ms)
        } else {
            None
        };
        Self {
            passive,
            remaining: merged.standard_remaining_basis_points(),
            verify_after_ms: quota_verification_delay(account_id, merged, now_ms),
        }
    }

    pub fn schedule<T: Send + Sync + 'static>(
        &self,
        service: &RefreshService<T>,
        identity: &RefreshIdentity,
        refresh_now: bool,
        retry_delay_ms: Option<u64>,
    ) {
        let kind = RefreshKind::Quota;
        if refresh_now && let Some(delay) = retry_delay_ms {
            service.respect_retry_after(identity, kind, delay);
        }
        if let Some((age, observed_at)) = self.passive {
            service.observe_passive_remaining(identity, age, observed_at, self.remaining);
        }
        if let Some(delay) = self.verify_after_ms {
            service.schedule_after(identity, kind, delay);
        }
        if refresh_now {
            service.mark_dirty(identity, kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::chatgpt::parse_codex_usage;

    #[test]
    fn only_complete_fresh_evidence_can_replace_a_poll_but_low_quota_always_accelerates_it() {
        let now = 10_000_000;
        let mut quota = parse_codex_usage(
            br#"{"rate_limit":{"primary_window":{"used_percent":99,"limit_window_seconds":18000,"reset_after_seconds":7200}}}"#,
            now - 500,
        )
        .unwrap()
        .quota
        .normalize(&Default::default())
        .unwrap()
        .0;
        quota.provider_credits_observed_at_ms = Some(now - 1_000);
        let subscription = Subscription {
            updated_at_ms: Some(now - 1_000),
            active_until_ms: Some(now + 3_600_000),
            ..Default::default()
        };
        let empty = QuotaSnapshot::default();
        let hint = |old, sub, incoming| {
            QuotaRefreshHint::from_usage("fixture", old, &quota, sub, incoming, now)
        };
        let full = hint(&empty, &subscription, Some(&quota));
        assert_eq!(full.passive, Some((1_000, now - 500)));
        assert_eq!(full.verify_after_ms, Some(60_000));
        assert!(hint(&quota, &subscription, Some(&quota)).passive.is_none());
        let unknown = Subscription::default();
        assert!(hint(&empty, &unknown, Some(&quota)).passive.is_none());
        for snapshot in [None, Some(&empty)] {
            let partial = hint(&empty, &subscription, snapshot);
            assert!(partial.passive.is_none());
            assert_eq!(partial.verify_after_ms, full.verify_after_ms);
        }
    }
}
