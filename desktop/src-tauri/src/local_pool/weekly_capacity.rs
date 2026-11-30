use super::{
    error::Result,
    models::{AccountRouteGroup, LocalAccountRecord, WeeklyCapacityCoverage},
    state::AccountCredentialFacts,
    store::telemetry_db::{CapacityObservation, TelemetryDb},
};
use std::collections::{BTreeMap, HashMap, HashSet};
use zenith_relay_core::{
    pricing::{PricingCatalog, PricingContext},
    protocol::WeeklyCapacityCoverageSummary,
    providers::chatgpt::OAuthClientKind,
    quota::QuotaWindow,
};

/// One set of observations for collection, account cards, and usage reports.
pub(super) struct WeeklyCapacityInputs<'a> {
    ledgers: Vec<SubscriptionLedger<'a>>,
    coverage: &'a WeeklyCapacityCoverage,
    catalog: &'a PricingCatalog,
    pricing: PricingContext,
    pricing_revision: String,
    now_ms: u64,
}

impl<'a> WeeklyCapacityInputs<'a> {
    pub(super) fn new(
        inventory: &'a [LocalAccountRecord],
        routes: &[AccountRouteGroup],
        account_facts: &HashMap<String, Option<AccountCredentialFacts>>,
        coverage: &'a WeeklyCapacityCoverage,
        catalog: &'a PricingCatalog,
        now_ms: u64,
    ) -> Self {
        // Subscription measurements use reference prices, not API-source overrides.
        let pricing = PricingContext::default();
        let pricing_revision = pricing.revision_key(catalog);
        Self {
            ledgers: subscription_ledgers(inventory, routes, account_facts, now_ms),
            coverage,
            catalog,
            pricing,
            pricing_revision,
            now_ms,
        }
    }

    pub(super) fn observations(&self) -> impl Iterator<Item = CapacityObservation<'_>> {
        self.ledgers.iter().filter_map(|ledger| {
            let (plan, window) = ledger.source?;
            let relay_only_since_ms = self.coverage.relay_only_since(&ledger.ledger)?;
            (window.observed_at_ms > relay_only_since_ms).then_some(CapacityObservation {
                ledger: &ledger.ledger,
                account_ids: &ledger.account_ids,
                plan,
                window,
                pricing_revision: &self.pricing_revision,
                now_ms: self.now_ms,
                relay_only_since_ms,
            })
        })
    }

    pub(super) fn record(&self, telemetry: &TelemetryDb) -> Result<()> {
        for observation in self.observations() {
            telemetry.observe_weekly_capacity(observation, self.catalog, &self.pricing)?;
        }
        Ok(())
    }

    pub(super) fn into_coverage_by_account(
        self,
    ) -> BTreeMap<String, WeeklyCapacityCoverageSummary> {
        self.ledgers
            .into_iter()
            .flat_map(|ledger| {
                let setting = WeeklyCapacityCoverageSummary {
                    mixed_usage: self.coverage.relay_only_since(&ledger.ledger).is_none(),
                    ledger_key: ledger.ledger,
                };
                ledger
                    .account_ids
                    .into_iter()
                    .map(move |id| (id, setting.clone()))
            })
            .collect()
    }
}

pub(super) struct SubscriptionLedger<'a> {
    pub(super) ledger: String,
    pub(super) account_ids: Vec<String>,
    pub(super) source: Option<(&'a str, &'a QuotaWindow)>,
}

pub(super) fn subscription_ledgers<'a>(
    inventory: &'a [LocalAccountRecord],
    routes: &[AccountRouteGroup],
    account_facts: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> Vec<SubscriptionLedger<'a>> {
    let mut ledgers = BTreeMap::<[u8; 32], (Vec<_>, Vec<_>)>::new();
    let mut native_workspaces = HashMap::new();
    let mut siwc_accounts = HashSet::new();
    for account in inventory {
        if account
            .provider_family
            .as_deref()
            .is_some_and(|provider| provider != "openai")
        {
            continue;
        }
        let id = account.account.id.as_str();
        let Some(facts) = account_facts.get(id).and_then(Option::as_ref) else {
            continue;
        };
        match facts.oauth_client_kind {
            OAuthClientKind::Codex | OAuthClientKind::ExcelBps => {
                if let Some(key) = facts.credit_balance_key {
                    native_workspaces.insert(id, key);
                    ledgers.entry(key).or_default().0.push(account);
                }
            }
            OAuthClientKind::Siwc if facts.has_oauth && facts.plan_use_enabled => {
                siwc_accounts.insert(id);
            }
            OAuthClientKind::Siwc => {}
        }
    }
    // Explicit links attribute local usage for the estimate. Only native
    // workspace evidence establishes the ledger and its observed quota.
    for group in routes {
        let mut keys = group
            .account_ids
            .iter()
            .filter_map(|id| native_workspaces.get(id.as_str()));
        let Some(key) = keys.next() else {
            continue;
        };
        if keys.any(|other| other != key) {
            continue;
        }
        if let Some((_, linked)) = ledgers.get_mut(key) {
            linked.extend(
                group
                    .account_ids
                    .iter()
                    .map(String::as_str)
                    .filter(|id| siwc_accounts.contains(id)),
            );
        }
    }
    let mut result = Vec::new();
    for (key, (accounts, linked)) in ledgers {
        let source = accounts
            .iter()
            .filter(|account| account.account.quota.error.is_none())
            .filter_map(|account| {
                let plan = account.account.subscription.plan_type.as_deref()?;
                let window = zenith_relay_core::protocol::api_equivalent_projection_window(
                    &account.account.quota,
                )?;
                CapacityObservation::usable_weekly_source(plan, window, now_ms)
                    .then_some((plan, window))
            })
            .max_by_key(|(_, window)| window.observed_at_ms);
        let mut ids = accounts
            .iter()
            .map(|account| account.account.id.as_str())
            .chain(linked)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        result.push(SubscriptionLedger {
            ledger: hex::encode(key),
            account_ids: ids.into_iter().map(str::to_owned).collect(),
            source,
        });
    }
    result
}
