use super::QuotaReader;
use crate::{
    AccountSchedulingResources, CandidateQuotaReference, QUOTA_STALE_AFTER_MS,
    quota::{
        AccountQuotaEvidence, FULL_QUOTA_BASIS_POINTS, LinkedAccountQuotaEvidence, QuotaSnapshot,
        QuotaSpendDeadline, Subscription, confirmed_observation_until, reported_subscription_plan,
        subscription_plan_changed,
    },
};
use std::borrow::Cow;

pub struct LinkedQuotaSource<'a> {
    account_id: Cow<'a, str>,
    quota: &'a QuotaSnapshot,
    expires_at_ms: u64,
    authoritative: bool,
}

impl<'a> LinkedQuotaSource<'a> {
    /// The host checks the grant, health and group before projecting quota.
    pub fn from_reader(
        account_id: impl Into<Cow<'a, str>>,
        method: impl Into<QuotaReader>,
        quota: &'a QuotaSnapshot,
        subscription_expiry_ms: Option<u64>,
        access_only_expiry_ms: Option<u64>,
    ) -> Option<Self> {
        let role = method.into();
        if !super::shares_quota(role) || quota.error.is_some() {
            return None;
        }
        Some(Self {
            account_id: account_id.into(),
            quota,
            expires_at_ms: subscription_expiry_ms
                .into_iter()
                .chain(access_only_expiry_ms)
                .min()
                .unwrap_or(u64::MAX),
            authoritative: role == QuotaReader::SharedLimit,
        })
    }

    pub fn limit_evidence(&self) -> Option<LinkedAccountQuotaEvidence> {
        let windows =
            AccountQuotaEvidence::from_snapshot(self.quota).with_source_expiry(self.expires_at_ms);
        (!windows.is_empty()).then(|| LinkedAccountQuotaEvidence {
            source_account_id: self.account_id.to_string(),
            windows,
            authoritative: self.authoritative,
        })
    }
}

pub struct LinkedQuotaProjection {
    pub ranking: Option<CandidateQuotaReference>,
    pub limits: Vec<LinkedAccountQuotaEvidence>,
}

impl LinkedQuotaProjection {
    pub fn from_sources<'a>(
        sources: impl IntoIterator<Item = LinkedQuotaSource<'a>>,
        now_ms: u64,
    ) -> Self {
        let mut limits = Vec::new();
        let ranking = preferred_quota_reference(sources.into_iter().filter_map(|source| {
            limits.extend(source.limit_evidence());
            quota_reference(
                source.account_id,
                source.quota,
                source.authoritative,
                source.expires_at_ms,
                now_ms,
            )
        }));
        Self { ranking, limits }
    }

    /// Project each selected route once into a fresh set of scheduling resources.
    /// The host resolves only the winning reader, using its own metadata interval.
    pub fn apply_to<'a>(
        self,
        resources: &mut AccountSchedulingResources,
        selected_id: &str,
        subscription: &Subscription,
        selected_plan: Option<&str>,
        now_ms: u64,
        reader: impl FnOnce(&str) -> Option<(Option<&'a str>, QuotaSpendDeadline)>,
    ) {
        if !self.limits.is_empty() {
            resources
                .linked_quota_limit_readers
                .insert(selected_id.to_owned(), self.limits);
        }
        let Some(reference) = self.ranking else {
            return;
        };
        if !resources.spend_deadlines.contains_key(selected_id)
            && !subscription.is_expired_or_forbidden(now_ms)
            && !subscription.is_free_plan()
            && let Some((plan, mut deadline)) = reader(&reference.source_account_id)
            && !subscription_plan_changed(
                plan.and_then(reported_subscription_plan),
                selected_plan.and_then(reported_subscription_plan),
            )
        {
            // The quota reference ends at an exclusive boundary. Spend deadlines
            // include their last valid millisecond; reset credits never transfer.
            if let Some(until) = reference.valid_until_ms {
                deadline.valid_until_ms = deadline.valid_until_ms.min(until.saturating_sub(1));
            }
            deadline.reset_credits = None;
            resources
                .spend_deadlines
                .insert(selected_id.to_owned(), deadline);
        }
        resources
            .quota_references
            .insert(selected_id.to_owned(), reference);
    }
}

/// Only a native reader sharing the physical limit may defer new work.
fn quota_reference(
    source_account_id: Cow<'_, str>,
    quota: &QuotaSnapshot,
    authoritative: bool,
    source_expiry_ms: u64,
    now_ms: u64,
) -> Option<CandidateQuotaReference> {
    let valid_until = |observed_at_ms: u64, reset_at_ms: Option<u64>| {
        confirmed_observation_until(
            observed_at_ms,
            now_ms,
            QUOTA_STALE_AFTER_MS,
            source_expiry_ms.min(reset_at_ms.unwrap_or(u64::MAX)),
        )
    };
    let reference =
        |remaining_basis_points, observed_at_ms, valid_until_ms, expected_reset_at_ms| {
            CandidateQuotaReference {
                source_account_id: source_account_id.into_owned(),
                remaining_basis_points: u64::from(remaining_basis_points),
                observed_at_ms,
                valid_until_ms: Some(valid_until_ms),
                block_when_exhausted: authoritative,
                expected_reset_at_ms,
            }
        };
    if authoritative {
        let mut exhausted = quota
            .standard_windows()
            .filter(|window| window.available_basis_points == Some(0))
            .peekable();
        if exhausted.peek().is_some() {
            let mut expected_reset = Some(0);
            return exhausted
                .filter_map(|window| {
                    let until = valid_until(window.observed_at_ms, window.reset_at_ms)?;
                    expected_reset = expected_reset
                        .zip(window.reset_at_ms)
                        .map(|(latest, reset)| reset.max(latest));
                    Some((until, window.observed_at_ms))
                })
                .max()
                .map(|(until, observed)| {
                    reference(
                        0,
                        observed,
                        until,
                        expected_reset.filter(|&reset| reset < source_expiry_ms),
                    )
                });
        }
        if quota.limit_reached {
            let observed = quota.quota_observed_at_ms()?;
            let until = valid_until(
                observed,
                quota
                    .standard_windows()
                    .filter_map(|window| window.reset_at_ms)
                    .min(),
            )?;
            return Some(reference(0, observed, until, None));
        }
    }
    let mut observed_at_ms = None;
    let mut remaining = FULL_QUOTA_BASIS_POINTS;
    let mut valid_until_ms = source_expiry_ms;
    for window in quota.standard_windows() {
        let value = window.available_basis_points?;
        if value > FULL_QUOTA_BASIS_POINTS {
            return None;
        }
        valid_until_ms =
            valid_until_ms.min(valid_until(window.observed_at_ms, window.reset_at_ms)?);
        remaining = remaining.min(value);
        observed_at_ms = Some(
            observed_at_ms.map_or(window.observed_at_ms, |previous: u64| {
                previous.min(window.observed_at_ms)
            }),
        );
    }
    Some(reference(
        if quota.limit_reached { 0 } else { remaining },
        observed_at_ms?,
        valid_until_ms,
        None,
    ))
}

fn preferred_quota_reference(
    readers: impl IntoIterator<Item = CandidateQuotaReference>,
) -> Option<CandidateQuotaReference> {
    readers.into_iter().reduce(|current, next| {
        if (next.block_when_exhausted, next.observed_at_ms)
            > (current.block_when_exhausted, current.observed_at_ms)
        {
            next
        } else {
            current
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::chatgpt::OAuthClientKind;
    use crate::quota::{
        AccountQuotaWindow, QuotaErrorState, QuotaWindow, QuotaWindowInput, QuotaWindowKind,
    };

    fn quota() -> QuotaSnapshot {
        QuotaSnapshot {
            primary: Some(
                QuotaWindow::normalize(
                    QuotaWindowInput {
                        kind: QuotaWindowKind::Primary,
                        available_percent: Some(40.0),
                        explicitly_full: None,
                        reset: None,
                        window_minutes: Some(300),
                        provider_cycle_id: None,
                        observed_at_ms: 90,
                    },
                    None,
                )
                .unwrap(),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn native_access_does_not_imply_the_counter_can_be_shared() {
        let valid = quota();
        for role in [
            QuotaReader::Unsupported,
            QuotaReader::LinkedOnly,
            QuotaReader::NativeOnly,
        ] {
            assert!(LinkedQuotaSource::from_reader("reader", role, &valid, None, None).is_none());
        }
        assert!(super::super::supports_native_quota(QuotaReader::NativeOnly));
        assert!(!super::super::supports_native_quota(
            QuotaReader::LinkedOnly
        ));
    }

    #[test]
    fn only_shared_counters_can_be_read_by_another_grant() {
        use super::super::{shares_quota, supports_native_quota, uses_linked_quota};
        use QuotaReader::*;
        for (role, own, share, linked) in [
            (Unsupported, false, false, false),
            (NativeOnly, true, false, false),
            (LinkedOnly, false, false, true),
            (SharedEstimate, true, true, false),
            (SharedLimit, true, true, false),
        ] {
            assert_eq!(supports_native_quota(role), own);
            assert_eq!(shares_quota(role), share);
            assert_eq!(uses_linked_quota(role), linked);
        }
    }

    #[test]
    fn ranking_and_cap_use_the_earlier_subscription_or_access_expiry() {
        let quota = quota();
        for (subscription, access) in [(150, 120), (120, 150)] {
            let project = |now| {
                LinkedQuotaProjection::from_sources(
                    LinkedQuotaSource::from_reader(
                        "excel",
                        OAuthClientKind::ExcelBps,
                        &quota,
                        Some(subscription),
                        Some(access),
                    ),
                    now,
                )
            };
            let confirmation = |projection: &LinkedQuotaProjection, now| {
                projection.limits[0].windows.confirmed_until(
                    AccountQuotaWindow::FiveHours,
                    now,
                    QUOTA_STALE_AFTER_MS,
                )
            };
            let before = project(119);
            assert_eq!(confirmation(&before, 119), Some(120));
            assert_eq!(before.ranking.unwrap().valid_until_ms, Some(120));
            let expired = project(120);
            assert_eq!(confirmation(&expired, 120), None);
            assert!(expired.ranking.is_none());
        }
    }

    #[test]
    fn linked_spending_belongs_to_the_ranked_reader_and_never_overrides_own_evidence() {
        let quota = quota();
        let deadline = QuotaSpendDeadline {
            expires_at_ms: 500,
            observed_at_ms: 90,
            valid_until_ms: 400,
            reset_credits: Some(crate::quota::QuotaSpendResets {
                count: 1,
                observed_at_ms: 90,
                valid_until_ms: 400,
            }),
        };
        let project = |selected: &Subscription, own: Option<QuotaSpendDeadline>| {
            let mut resources = AccountSchedulingResources::default();
            if let Some(own) = own {
                resources.spend_deadlines.insert("selected".into(), own);
            }
            let readers = [
                ("estimate", QuotaReader::SharedEstimate),
                ("limit", QuotaReader::SharedLimit),
            ]
            .into_iter()
            .filter_map(|(id, role)| {
                LinkedQuotaSource::from_reader(id, role, &quota, None, Some(120))
            });
            LinkedQuotaProjection::from_sources(readers, 100).apply_to(
                &mut resources,
                "selected",
                selected,
                selected.plan_type.as_deref(),
                100,
                |id| {
                    assert_eq!(id, "limit");
                    assert!(own.is_none());
                    Some((Some("plus"), deadline))
                },
            );
            assert_eq!(resources.linked_quota_limit_readers["selected"].len(), 2);
            assert_eq!(
                resources.quota_references["selected"].source_account_id,
                "limit"
            );
            resources.spend_deadlines.get("selected").copied()
        };
        let mut selected = Subscription::default();
        let inherited = project(&selected, None).unwrap();
        assert_eq!(inherited.valid_until_ms, 119);
        assert_eq!(inherited.reset_credits, None);
        assert_eq!(project(&selected, Some(deadline)), Some(deadline));
        selected.plan_type = Some("pro".into());
        assert_eq!(project(&selected, None), None);
        selected.plan_type = Some("ChatGPT Plus".into());
        assert_eq!(project(&selected, None).unwrap().valid_until_ms, 119);
        selected.active_until_ms = Some(100);
        assert_eq!(project(&selected, None), None);
    }

    #[test]
    fn failed_empty_and_non_native_observations_do_not_replace_a_usable_reader() {
        let valid = quota();
        let failed = QuotaSnapshot {
            error: Some(QuotaErrorState::new("quota_timeout", 100)),
            ..quota()
        };
        let empty = QuotaSnapshot::default();
        let projection = LinkedQuotaProjection::from_sources(
            [
                ("failed", OAuthClientKind::ExcelBps, &failed),
                ("empty", OAuthClientKind::ExcelBps, &empty),
                ("not-native", OAuthClientKind::Siwc, &valid),
                ("codex", OAuthClientKind::Codex, &valid),
            ]
            .into_iter()
            .filter_map(|(id, method, quota)| {
                LinkedQuotaSource::from_reader(id, method, quota, None, None)
            }),
            100,
        );
        assert_eq!(projection.limits.len(), 1);
        assert_eq!(projection.limits[0].source_account_id, "codex");
        let ranking = projection.ranking.unwrap();
        assert_eq!(ranking.source_account_id, "codex");
        assert_eq!(ranking.remaining_basis_points, 4_000);
        assert!(!ranking.block_when_exhausted);
    }
}
