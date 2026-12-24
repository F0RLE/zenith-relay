//! Provider-native counters. Never invent a period, a balance, or a reset.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderQuotaUnit {
    Requests,
    Tokens,
    Credits,
    BasisPoints,
    MicroUsd,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaPeriod {
    Fixed,
    Rolling,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaFunding {
    Included,
    PaidCredits,
    ExternalBalance,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaOrigin {
    NativeAccount,
    ProviderCounter,
    SubscriptionUsage,
    PlanRemains,
    ResponseHeaders,
    LinkedAccount,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaFreshness {
    Unknown,
    Stale,
    Fresh,
}

/// Adapter-assigned identifiers, never a provider account, URL or credential.
/// Equal group IDs within a physical capacity share a counter across models.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowAttribution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<QuotaPeriod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding: Option<QuotaFunding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<QuotaOrigin>,
    /// A provider's explicit exhausted status, independent of its rounded
    /// percentage. A percentage alone never authorizes a paid transition.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirmed_exhaustion: bool,
}

impl WindowAttribution {
    fn empty(&self) -> bool {
        self == &Self::default()
    }

    fn valid(&self) -> bool {
        [&self.group, &self.bucket].into_iter().flatten().all(|id| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderWindow {
    /// None means the entire subscription. No substring matching.
    pub model: Option<String>,
    pub period_seconds: Option<u64>,
    pub unit: ProviderQuotaUnit,
    pub limit: u64,
    pub remaining: u64,
    pub reset_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "WindowAttribution::empty")]
    pub attribution: WindowAttribution,
    /// Only present for a still-active block retained from a partial read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_at_ms: Option<u64>,
}

impl ProviderWindow {
    fn supplemental(&self) -> bool {
        matches!(
            self.attribution.funding,
            Some(QuotaFunding::PaidCredits | QuotaFunding::ExternalBalance)
        )
    }

    pub fn valid(&self) -> bool {
        self.limit > 0
            && self.remaining <= self.limit
            && self.attribution.valid()
            && (!self.attribution.confirmed_exhaustion
                || (self.remaining == 0
                    && self.attribution.funding == Some(QuotaFunding::Included)
                    && self.attribution.origin.is_some()))
            && (self.attribution.group.is_none() || self.model.is_some())
            && (self.unit != ProviderQuotaUnit::BasisPoints || self.limit == 10_000)
            && self.period_seconds != Some(0)
            && self
                .retained_at_ms
                .is_none_or(|at| at != 0 && self.remaining == 0)
            && self.model.as_ref().is_none_or(|m| {
                !m.is_empty() && m.len() <= 256 && m.trim() == m && !m.chars().any(char::is_control)
            })
    }

    fn applies(&self, model: &str) -> bool {
        self.model
            .as_ref()
            .is_none_or(|id| id.eq_ignore_ascii_case(model))
    }

    fn same_scope(&self, other: &Self) -> bool {
        self.period_seconds == other.period_seconds
            && self.unit == other.unit
            && match (&self.model, &other.model) {
                (None, None) => true,
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => false,
            }
    }

    fn same_counter(&self, other: &Self) -> bool {
        self.same_scope(other)
            && self.attribution.group == other.attribution.group
            && self.attribution.bucket == other.attribution.bucket
            && self.attribution.funding == other.attribution.funding
            && self.attribution.period == other.attribution.period
            && self.attribution.origin == other.attribution.origin
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderQuota {
    pub observed_at_ms: u64,
    pub windows: Vec<ProviderWindow>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderBudget {
    pub quota: ProviderQuota,
    /// Zero disables the manual reserve. Unknown is not permission to
    /// cross a configured reserve, nor is it evidence for paid fallback.
    pub reserve_basis_points: u16,
}

#[derive(Default)]
pub(crate) struct Reading {
    pub remaining: Option<u64>,
    pub origin: Option<QuotaOrigin>,
    pub has_observation: bool,
    /// Current zero, independent of whether the issuer also provided a reset.
    pub verified_zero: bool,
    pub confirmed_empty: bool,
    pub reserve_blocked: bool,
    pub blocked: bool,
    pub wait_until: Option<u64>,
}

impl ProviderBudget {
    pub fn valid(&self) -> bool {
        self.reserve_basis_points <= 10_000 && self.quota.valid()
    }

    pub(crate) fn reading(&self, model: &str, now: u64, ttl: u64) -> Reading {
        self.quota
            .reading(model, now, ttl, self.reserve_basis_points)
    }

    pub(crate) fn guarded_observation(
        &self,
        model: Option<&str>,
        now: u64,
        ttl: u64,
    ) -> Option<u64> {
        self.shared_guard(model, None, now, ttl)
    }

    pub(crate) fn shared_guard(
        &self,
        model: Option<&str>,
        sibling: Option<&str>,
        now: u64,
        ttl: u64,
    ) -> Option<u64> {
        let reserve = self.reserve_basis_points;
        let observed = self.quota.observed_at_ms;
        if reserve == 0 || !super::observation_is_fresh(Some(observed), now, ttl) {
            return None;
        }
        self.quota
            .windows
            .iter()
            .filter(|w| match model {
                None => w.model.is_none(),
                Some(id) => w.model.is_some() && w.applies(id),
            })
            .any(|w| {
                let available = u128::from(w.remaining) * 10_000;
                let limit = u128::from(w.limit);
                w.valid()
                    && !w.supplemental()
                    && w.reset_at_ms.is_none_or(|t| t > now)
                    && available > u128::from(reserve) * limit
                    && available <= (u128::from(reserve) + 100) * limit
                    && sibling.is_none_or(|other| {
                        w.applies(other)
                            || (w.attribution.group.is_some()
                                && self.quota.windows.iter().any(|peer| {
                                    peer.attribution.group == w.attribution.group
                                        && peer.applies(other)
                                }))
                    })
            })
            .then_some(observed)
    }
}

impl ProviderQuota {
    pub(crate) const MAX_WINDOWS: usize = 512;

    /// A failed refresh revokes spend evidence immediately, even inside the
    /// usual freshness interval. Keep zeroes on their original deadlines.
    pub(crate) fn keep_blocks_only(&mut self) -> bool {
        let mut changed = false;
        self.windows.retain_mut(|window| {
            if window.remaining > 0 {
                changed = true;
                return false;
            }
            if window.retained_at_ms.is_none() {
                window.retained_at_ms = Some(self.observed_at_ms);
                changed = true;
            }
            true
        });
        changed
    }

    pub(crate) fn valid(&self) -> bool {
        self.windows.len() <= Self::MAX_WINDOWS
            && (self.windows.is_empty() || self.observed_at_ms != 0)
            && self
                .windows
                .iter()
                .all(|w| w.valid() && w.retained_at_ms.is_none_or(|at| at <= self.observed_at_ms))
    }

    /// Checkpoint only active guards. With no provider reset the guard lasts
    /// for the original observation's freshness interval, not the next read's.
    pub fn blocks_at(&self, now: u64, ttl: u64) -> impl Iterator<Item = ProviderWindow> + '_ {
        self.windows.iter().filter_map(move |window| {
            let at = window.retained_at_ms.unwrap_or(self.observed_at_ms);
            if window.remaining != 0
                || window.supplemental()
                || !window.valid()
                || at == 0
                || at > self.observed_at_ms
                || self.observed_at_ms > now
                || !match window.reset_at_ms {
                    Some(reset) => reset > now,
                    None => super::observation_is_fresh(Some(at), now, ttl),
                }
            {
                return None;
            }
            let mut retained = window.clone();
            retained.retained_at_ms = Some(at);
            Some(retained)
        })
    }

    // Stats, admission and live leases each merge observations independently.
    // An old snapshot without attribution may be superseded only by a unique
    // included counter from the registered plan, never a wallet or a label.
    fn replaces_legacy(&self, old: &ProviderWindow, origin: Option<QuotaOrigin>) -> bool {
        let Some(origin) = origin else { return false };
        let prior = &old.attribution;
        if prior.period.is_some() {
            return false;
        }
        let mut readings = self.windows.iter().filter(|w| {
            w.attribution.origin == Some(origin)
                && w.attribution.funding == Some(QuotaFunding::Included)
                && w.retained_at_ms.is_none()
                && w.same_scope(old)
        });
        let Some(new) = readings.next() else {
            return false;
        };
        readings.next().is_none()
            && (prior.empty()
                || (prior.origin == Some(origin)
                    && prior.funding == Some(QuotaFunding::Included)
                    && prior.group == new.attribution.group
                    && prior.bucket == new.attribution.bucket))
    }

    /// A missing bucket is not a refill. Never promote its old zero to a
    /// fresh observation, even if other models keep reporting successfully.
    pub(crate) fn retain_blocks(
        &mut self,
        previous: &Self,
        origin: Option<QuotaOrigin>,
        ttl: u64,
    ) -> bool {
        for old in previous.blocks_at(self.observed_at_ms, ttl) {
            if self.windows.iter().any(|new| old.same_counter(new))
                || self.replaces_legacy(&old, origin)
            {
                continue;
            }
            if self.windows.len() >= Self::MAX_WINDOWS {
                return false;
            }
            self.windows.push(old);
        }
        true
    }

    pub(crate) fn reading(&self, model: &str, now: u64, ttl: u64, reserve: u16) -> Reading {
        let mut result = Reading::default();
        let observed = self.observed_at_ms;
        let recent = super::observation_is_fresh(Some(observed), now, ttl);
        for window in self.windows.iter().filter(|w| w.applies(model)) {
            // A separate wallet is neither subscription headroom nor a
            // subscription limit. It cannot authorize paid overflow.
            if window.supplemental() {
                continue;
            }
            result.has_observation = true;
            if !window.valid() || observed > now || window.reset_at_ms.is_some_and(|t| t <= now) {
                result.reserve_blocked |= reserve != 0;
                continue;
            }
            let fresh = recent && window.retained_at_ms.is_none();
            if window.remaining == 0 {
                if let Some(reset) = window.reset_at_ms {
                    result.wait_until = Some(result.wait_until.unwrap_or_default().max(reset));
                } else if super::observation_is_fresh(
                    window.retained_at_ms.or(Some(observed)),
                    now,
                    ttl,
                ) {
                    result.blocked = true;
                }
                // A rounded zero percent can still represent spendable units.
                let verified = fresh
                    && (window.unit != ProviderQuotaUnit::BasisPoints
                        || window.attribution.confirmed_exhaustion);
                result.verified_zero |= verified;
                result.confirmed_empty |= verified && window.reset_at_ms.is_some();
            }
            if fresh {
                let ratio = u128::from(window.remaining) * 10_000 / u128::from(window.limit);
                // Rounding a tiny positive balance down must not mean exhaustion.
                let bp = (ratio as u64).max(u64::from(window.remaining > 0));
                if result.remaining.is_none_or(|old| bp < old) {
                    result.remaining = Some(bp);
                    result.origin = Some(
                        window
                            .attribution
                            .origin
                            .unwrap_or(QuotaOrigin::ProviderCounter),
                    );
                }
                result.reserve_blocked |= reserve != 0
                    && u128::from(window.remaining) * 10_000
                        <= u128::from(reserve) * u128::from(window.limit);
            }
        }
        result.reserve_blocked |= reserve != 0 && result.remaining.is_none();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paid_wallet_neither_blocks_included_usage_nor_funds_a_reserve() {
        let mut quota: ProviderQuota = serde_json::from_value(serde_json::json!({
            "observedAtMs": 10, "windows": [{
                "model": null, "periodSeconds": 3600, "unit": "credits", "limit": 100,
                "remaining": 0, "resetAtMs": 100, "attribution": {"funding":"paid_credits"}
            }, {
                "model": "one", "periodSeconds": 3600, "unit": "credits", "limit": 100,
                "remaining": 25, "resetAtMs": 100,
                "attribution": {"funding":"included", "origin":"plan_remains"}
            }]
        }))
        .unwrap();
        let reading = quota.reading("one", 15, 60, 10);
        assert_eq!(reading.remaining, Some(2500));
        assert_eq!(reading.origin, Some(QuotaOrigin::PlanRemains));
        assert!(!reading.blocked && !reading.reserve_blocked && !reading.confirmed_empty);
        assert_eq!(reading.wait_until, None);
        quota.windows[0].remaining = 90;
        let other = quota.reading("other", 15, 60, 10);
        assert_eq!(other.remaining, None);
        assert!(other.reserve_blocked);
    }

    #[test]
    fn old_windows_round_trip_and_independent_buckets_do_not_refill_each_other() {
        let old = serde_json::json!({
            "model": null, "periodSeconds": 86400, "unit": "credits",
            "limit": 100, "remaining": 0, "resetAtMs": 900
        });
        let mut window: ProviderWindow = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&window).unwrap(), old);
        window.attribution.bucket = Some("regular".into());
        window.attribution.funding = Some(QuotaFunding::Included);
        window.attribution.period = Some(QuotaPeriod::Rolling);
        let previous = ProviderQuota {
            observed_at_ms: 100,
            windows: vec![window.clone()],
        };
        window.attribution.bucket = Some("bonus".into());
        window.remaining = 100;
        let mut partial = ProviderQuota {
            observed_at_ms: 110,
            windows: vec![window],
        };
        assert!(partial.retain_blocks(&previous, None, 500));
        assert_eq!(partial.windows.len(), 2);
        let reading = partial.reading("m", 111, 500, 0);
        assert_eq!(reading.wait_until, Some(900));
        assert!(!reading.confirmed_empty);
        partial.windows.truncate(1);
        partial.windows[0].attribution.funding = Some(QuotaFunding::PaidCredits);
        partial.windows[0].remaining = 0;
        assert!(!partial.reading("m", 111, 500, 0).confirmed_empty);
        partial.windows[0].attribution.group = Some("ambiguous".into());
        assert!(!partial.valid());
    }

    #[test]
    fn an_undated_zero_keeps_its_original_age_across_partial_and_failed_reads() {
        let mut first: ProviderQuota = serde_json::from_value(serde_json::json!({
            "observedAtMs":100, "windows":[{
                "unit":"basis_points","periodSeconds":86400,"limit":10000,"remaining":0,
                "attribution":{"origin":"provider_counter","funding":"included","bucket":"daily"}
            }]
        }))
        .unwrap();
        let mut weekly = first.windows[0].clone();
        weekly.attribution.bucket = Some("weekly".into());
        weekly.period_seconds = Some(604800);
        weekly.remaining = 7500;
        let mut partial = ProviderQuota {
            observed_at_ms: 110,
            windows: vec![weekly],
        };
        assert!(partial.retain_blocks(&first, None, 30));
        assert!(partial.valid());
        assert_eq!(partial.windows[1].retained_at_ms, Some(100));
        assert_eq!(partial.windows[1].reset_at_ms, None);
        let guard = partial.reading("m", 130, 30, 0);
        assert!(guard.blocked && !guard.confirmed_empty && !guard.verified_zero);
        assert_eq!(guard.wait_until, None);
        assert!(!partial.reading("m", 131, 30, 0).blocked);
        assert!(partial.keep_blocks_only());
        assert_eq!(partial.windows.len(), 1);
        assert!(partial.reading("m", 125, 30, 0).blocked);
        assert_eq!(partial.reading("m", 125, 30, 0).remaining, None);
        let mut next = ProviderQuota {
            observed_at_ms: 125,
            windows: vec![],
        };
        assert!(next.retain_blocks(&partial, None, 30));
        assert_eq!(next.blocks_at(130, 30).count(), 1);
        assert_eq!(next.blocks_at(131, 30).count(), 0);
        first.observed_at_ms = 126;
        first.windows[0].remaining = 100;
        assert!(first.retain_blocks(&next, None, 30));
        assert_eq!(first.windows.len(), 1);
        assert!(!first.reading("m", 127, 30, 0).blocked);
    }

    #[test]
    fn a_token_window_cannot_erase_a_request_limit_for_the_same_period() {
        let mut quota = ProviderQuota {
            observed_at_ms: 100,
            windows: vec![ProviderWindow {
                model: None,
                period_seconds: Some(60),
                unit: ProviderQuotaUnit::Requests,
                limit: 10,
                remaining: 0,
                reset_at_ms: Some(200),
                attribution: Default::default(),
                retained_at_ms: None,
            }],
        };
        let mut tokens = quota.clone();
        tokens.observed_at_ms = 110;
        tokens.windows[0].unit = ProviderQuotaUnit::Tokens;
        tokens.windows[0].remaining = 4;
        assert!(tokens.retain_blocks(&quota, None, 100));
        let blocked = tokens.reading("model", 120, 100, 0);
        assert_eq!(blocked.wait_until, Some(200));
        assert!(!blocked.confirmed_empty);
        quota.observed_at_ms = 130;
        quota.windows[0].remaining = 5;
        assert!(quota.retain_blocks(&tokens, None, 100));
        assert_eq!(quota.reading("model", 140, 100, 0).wait_until, None);
    }

    #[test]
    fn strictest_applicable_window_wins_but_stale_is_not_purchase_evidence() {
        let shared = ProviderWindow {
            model: None,
            period_seconds: None,
            unit: ProviderQuotaUnit::Credits,
            remaining: u64::MAX / 2,
            limit: u64::MAX,
            reset_at_ms: None,
            attribution: Default::default(),
            retained_at_ms: None,
        };
        let mut budget = ProviderBudget {
            quota: ProviderQuota {
                observed_at_ms: 100,
                windows: vec![
                    ProviderWindow {
                        model: Some("A".into()),
                        remaining: 0,
                        reset_at_ms: Some(200),
                        ..shared.clone()
                    },
                    shared,
                ],
            },
            ..Default::default()
        };
        assert_eq!(budget.reading("b", 110, 30).remaining, Some(4999));
        assert!(budget.reading("a", 110, 30).confirmed_empty);
        let stale = budget.reading("a", 190, 30);
        assert_eq!(stale.wait_until, Some(200));
        assert!(!stale.confirmed_empty && !stale.reserve_blocked);
        assert_eq!(budget.reading("a", 200, 30).wait_until, None);
        budget.reserve_basis_points = 100;
        assert!(budget.reading("a", 200, 30).reserve_blocked);
        assert!(!budget.reading("b", 110, 30).reserve_blocked);
        assert!(budget.reading("b", 99, 30).reserve_blocked);
        let mut partial = ProviderQuota {
            observed_at_ms: 130,
            windows: vec![budget.quota.windows[1].clone()],
        };
        assert!(partial.retain_blocks(&budget.quota, None, 100));
        let a = partial.reading("a", 131, 100, 0);
        assert_eq!(a.wait_until, Some(200));
        assert!(!a.confirmed_empty);
        assert_eq!(partial.reading("b", 131, 100, 0).remaining, Some(4999));
        assert_eq!(partial.reading("a", 200, 100, 0).wait_until, None);
    }
}
