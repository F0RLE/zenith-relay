use crate::local_pool::{models::LocalAccountRecord, store::LocalPoolStore};
use zenith_relay_core::{
    automations::reset_resources::{WeeklyResetMode, weekly_reset_mode},
    providers::chatgpt::{OAuthClientKind, QuotaRefreshOutcome, SUBSCRIPTION_REFRESH_INTERVAL_MS},
    quota::{Subscription, SubscriptionStatus},
    scheduler::refresh::{QuotaReaderSchedule, RefreshKind},
};

const READER_SUBSCRIPTION_MS: u64 = 6 * 60 * 60_000;

/// Only an explicitly linked, unselected Excel connection is a reader.
/// Standalone Excel and selected execution routes keep their own lifecycle.
#[derive(Clone, Copy, Debug)]
pub(in crate::local_pool) struct ExcelReader {
    needed: bool,
    capped: bool,
    weekly: Option<WeeklyResetMode>,
}

impl ExcelReader {
    pub(in crate::local_pool) fn resolve(
        store: &LocalPoolStore,
        account: &LocalAccountRecord,
    ) -> Option<Self> {
        if account.oauth_client_kind != Some(OAuthClientKind::ExcelBps) || account.account.in_pool {
            return None;
        }
        let id = &account.account.id;
        let group = store.gateway().account_route_group(id)?;
        if group.selected_account_id == *id {
            return None;
        }
        let selected = store.account(&group.selected_account_id)?;
        Some(Self {
            needed: selected.account.in_pool && selected.can_monitor_quota(),
            capped: !selected.quota_limits.is_unlimited(),
            weekly: weekly_reset_mode(&store.automations().tasks, account, selected),
        })
    }

    pub(super) fn automatic(self, kind: RefreshKind) -> bool {
        self.needed && kind == RefreshKind::Quota
    }

    pub(super) fn schedule(self, record: &LocalAccountRecord, now_ms: u64) -> QuotaReaderSchedule {
        let account = &record.account;
        let guarded = self.capped || self.weekly == Some(WeeklyResetMode::Threshold);
        QuotaReaderSchedule::new(&account.id, &account.quota, guarded, now_ms)
    }

    pub(in crate::local_pool) fn subscription_interval(
        subscription: &Subscription,
        now_ms: u64,
    ) -> u64 {
        if subscription.status == SubscriptionStatus::Active
            && subscription
                .active_until_ms
                .is_some_and(|expiry| expiry > now_ms.saturating_add(READER_SUBSCRIPTION_MS))
        {
            READER_SUBSCRIPTION_MS
        } else {
            SUBSCRIPTION_REFRESH_INTERVAL_MS
        }
    }

    pub(in crate::local_pool) fn subscription_due(
        self,
        subscription: &Subscription,
        quota: &QuotaRefreshOutcome,
        now_ms: u64,
    ) -> bool {
        // A first observation or a plan change may have a timestamp but no
        // expiry. Only the independent subscription guard can throttle it.
        if subscription.active_until_ms.is_none() {
            return true;
        }
        // Reserve redemption still requires the normal freshness bound.
        // Return to that cadence before the weekly window reaches zero.
        let reserve_due = self.weekly == Some(WeeklyResetMode::Reserve)
            && matches!(quota, QuotaRefreshOutcome::Updated(result)
                if result.quota.reset_credits_available != Some(0)
                    && result.quota.secondary.as_ref()
                        .and_then(|window| window.available_percent)
                        .is_some_and(|left| left <= 1.0));
        let interval = if reserve_due {
            SUBSCRIPTION_REFRESH_INTERVAL_MS
        } else {
            Self::subscription_interval(subscription, now_ms)
        };
        subscription
            .updated_at_ms
            .and_then(|at| now_ms.checked_sub(at))
            .is_none_or(|age| age >= interval)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::{
        models::AccountRouteGroup,
        refresh::tests::{account, cleanup, state},
    };
    use zenith_relay_core::quota::AccountQuotaWindow;

    #[tokio::test]
    async fn only_the_linked_excel_reader_follows_pool_membership_and_caps() {
        let state = state();
        let mut selected = account();
        selected.oauth_client_kind = Some(OAuthClientKind::Siwc);
        let mut reader = account();
        reader.oauth_client_kind = Some(OAuthClientKind::ExcelBps);
        {
            let mut store = state.store().unwrap();
            store.upsert_account(selected.clone()).unwrap();
            store.upsert_account(reader.clone()).unwrap();
            assert!(ExcelReader::resolve(&store, &reader).is_none());
            let mut gateway = store.gateway().clone();
            gateway.account_routes.push(AccountRouteGroup {
                account_ids: vec![selected.account.id.clone(), reader.account.id.clone()],
                selected_account_id: selected.account.id.clone(),
                notes_account_id: None,
            });
            store.replace_gateway(gateway.clone()).unwrap();
            let policy = || ExcelReader::resolve(&store, &reader).unwrap();
            assert!(!policy().automatic(RefreshKind::Quota));
            assert!(!policy().automatic(RefreshKind::Models));
            assert!(ExcelReader::resolve(&store, &selected).is_none());

            let mut changes = store.refresh_changes();
            selected.account.in_pool = true;
            store.upsert_account(selected.clone()).unwrap();
            assert!(changes.has_changed().unwrap());
            changes.borrow_and_update();
            let active = ExcelReader::resolve(&store, &reader).unwrap();
            assert!(active.automatic(RefreshKind::Quota));
            assert!(!active.automatic(RefreshKind::Models));
            assert!(!active.capped);
            selected
                .quota_limits
                .set_basis_points(AccountQuotaWindow::FiveHours, 8_000)
                .unwrap();
            store.upsert_account(selected.clone()).unwrap();
            assert!(changes.has_changed().unwrap());
            assert!(ExcelReader::resolve(&store, &reader).unwrap().capped);

            selected.account.in_pool = false;
            store.upsert_account(selected).unwrap();
            gateway.account_routes[0].selected_account_id = reader.account.id.clone();
            store.replace_gateway(gateway).unwrap();
            assert!(ExcelReader::resolve(&store, &reader).is_none());
        }
        cleanup(state).await;
    }

    #[test]
    fn known_expiry_slows_only_optional_metadata_until_the_last_six_hours() {
        let hour = 3_600_000;
        let reader = ExcelReader {
            needed: true,
            capped: false,
            weekly: None,
        };
        let quota = QuotaRefreshOutcome::Updated(Box::default());
        let mut subscription = Subscription {
            plan_type: Some("plus".into()),
            active_until_ms: Some(24 * hour),
            status: SubscriptionStatus::Active,
            updated_at_ms: Some(hour),
        };
        assert!(!reader.subscription_due(&subscription, &quota, 7 * hour - 1));
        assert!(reader.subscription_due(&subscription, &quota, 7 * hour));
        subscription.updated_at_ms = Some(17 * hour);
        assert!(reader.subscription_due(&subscription, &quota, 18 * hour));
        subscription.active_until_ms = None;
        assert!(reader.subscription_due(&subscription, &quota, 17 * hour));
        subscription.updated_at_ms = None;
        assert!(reader.subscription_due(&subscription, &quota, 18 * hour));
    }

    #[test]
    fn weekly_reserve_restores_normal_metadata_cadence_on_the_incoming_low_window() {
        use zenith_relay_core::quota::{QuotaRefreshResult, QuotaWindowInput, QuotaWindowKind};
        let mut reader = ExcelReader {
            needed: true,
            capped: false,
            weekly: Some(WeeklyResetMode::Reserve),
        };
        let now = 3_600_000;
        let subscription = Subscription {
            plan_type: Some("plus".into()),
            active_until_ms: Some(24 * now),
            status: SubscriptionStatus::Active,
            updated_at_ms: Some(1),
        };
        let quota = |left, credits| {
            let mut result = QuotaRefreshResult::default();
            result.quota.reset_credits_available = Some(credits);
            result.quota.secondary = Some(QuotaWindowInput {
                kind: QuotaWindowKind::Secondary,
                available_percent: Some(left),
                explicitly_full: None,
                reset: None,
                window_minutes: Some(10_080),
                provider_cycle_id: None,
                observed_at_ms: now,
            });
            QuotaRefreshOutcome::Updated(Box::new(result))
        };
        assert!(!reader.subscription_due(&subscription, &quota(50.0, 1), now));
        assert!(reader.subscription_due(&subscription, &quota(1.0, 1), now));
        assert!(reader.subscription_due(&subscription, &quota(0.0, 1), now));
        assert!(!reader.subscription_due(&subscription, &quota(0.0, 0), now));
        reader.weekly = None;
        assert!(!reader.subscription_due(&subscription, &quota(0.0, 1), now));
    }
}
