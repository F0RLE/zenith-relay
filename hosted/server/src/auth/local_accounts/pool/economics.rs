//! Private local-pool observations, separate from Hosted settlement.
mod estimates;
mod weekly;

use super::{Store, Workspace, now_ms};
use atomicwrites::AllowOverwrite;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use uuid::Uuid;
use zenith_relay_core::{
    ApiEquivalentUsage, AttemptOutcome, CatalogPriceResolver, UsageEvent, UsageValue, error_codes,
    is_image_model_id,
    poison::mutex,
    pricing::{PricingCatalog, PricingCatalogLoader, PricingContext},
    protocol::QuotaWindowUsage,
    providers::connectors::AccountMethod,
};

const MAX_PENDING_SENDS: usize = 2_048;
const MAX_REMEMBERED_ATTEMPTS: usize = 16_384;
pub(in crate::auth::local_accounts) const SUMMARY_LIMIT: usize = 256 * 1_024;
pub(in crate::auth::local_accounts) const SUMMARY_FILE: &str = "pool-usage-v1.json";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
type Totals = BTreeMap<Uuid, MeasuredUsage>;
type AttemptKey = (Arc<str>, u16);
static EMPTY_PRICES: LazyLock<PricingCatalog> = LazyLock::new(PricingCatalog::empty);
static PRICE_CONTEXT: LazyLock<PricingContext> = LazyLock::new(PricingContext::default);

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
struct MeasuredUsage {
    value: Option<UsageValue>,
    incomplete: bool,
}

#[derive(Default)]
struct Capture {
    totals: Totals,
    estimates: estimates::Sample,
    pending: VecDeque<weekly::Send>,
    attempts: HashSet<AttemptKey>,
    attempt_order: VecDeque<AttemptKey>,
    dropped_through: u64,
    dirty: bool,
}

impl Capture {
    fn remember_attempt(&mut self, event: &UsageEvent) -> bool {
        // Discovery can report a send before a follow-up fails to dispatch
        // and reports the same attempt again. The IDs stay only in memory.
        let key = (Arc::from(event.request_id.as_str()), event.attempt);
        if !self.attempts.insert(key.clone()) {
            return false;
        }
        if self.attempt_order.len() == MAX_REMEMBERED_ATTEMPTS
            && let Some(old) = self.attempt_order.pop_front()
        {
            self.attempts.remove(&old);
        }
        self.attempt_order.push_back(key);
        true
    }
}

pub(in crate::auth::local_accounts) struct Economics {
    file: Option<PathBuf>,
    pricing: Option<PricingCatalogLoader>,
    capture: Mutex<Capture>,
    weekly: Mutex<weekly::Tracker>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MethodUsage {
    client_kind: AccountMethod,
    api_equivalent: Option<UsageValue>,
    incomplete: bool,
}

fn display_usage(value: UsageValue) -> bool {
    [value.micro_usd, value.priced_tokens, value.unpriced_tokens]
        .into_iter()
        .all(|n| n <= MAX_SAFE_INTEGER)
}

#[derive(Serialize)]
pub(in crate::auth::local_accounts) struct AccountEconomicsView {
    api_equivalent: Option<UsageValue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    methods: Vec<MethodUsage>,
    purchase_cost_micro_usd: Option<u64>,
    usage_incomplete: bool,
    ledger_key: Option<String>,
    quota_window_usage: Option<QuotaWindowUsage>,
}

#[derive(Default)]
pub(in crate::auth::local_accounts) struct EconomicsSnapshot {
    totals: Totals,
    forecasts: weekly::Forecasts,
}

impl EconomicsSnapshot {
    pub(in crate::auth::local_accounts) fn account(
        &self,
        id: Uuid,
        linked: impl Iterator<Item = (Uuid, AccountMethod)>,
        cost: Option<u64>,
    ) -> AccountEconomicsView {
        let mut value: Option<UsageValue> = None;
        let mut incomplete = false;
        let mut methods = Vec::new();
        for (route, client_kind) in linked {
            let measurement = self.totals.get(&route).copied().unwrap_or_default();
            if let Some(part) = measurement.value {
                value.get_or_insert_default().merge(part);
            }
            incomplete |= measurement.incomplete;
            methods.push(MethodUsage {
                client_kind,
                api_equivalent: measurement.value.filter(|v| display_usage(*v)),
                incomplete: measurement.incomplete,
            });
        }
        if methods.len() < 2 {
            methods.clear();
        }
        let api_equivalent = value.filter(|v| display_usage(*v));
        let ledger_key = self.forecasts.by_account.get(&id).cloned();
        let quota_window_usage = ledger_key
            .as_ref()
            .and_then(|key| self.forecasts.values.get(key))
            .cloned();
        AccountEconomicsView {
            api_equivalent,
            methods,
            purchase_cost_micro_usd: cost.filter(|&n| n <= MAX_SAFE_INTEGER),
            usage_incomplete: incomplete || api_equivalent != value,
            ledger_key,
            quota_window_usage,
        }
    }
}

impl Economics {
    pub(super) fn open(store: &Store, pricing: Option<PricingCatalogLoader>) -> Self {
        let path = store.sidecar(SUMMARY_FILE);
        let (file, totals) = match read_totals(&path) {
            Ok(totals) => (Some(path), totals),
            Err(()) => {
                eprintln!("Cannot read local pool usage; the existing file was left unchanged.");
                (None, Totals::new())
            }
        };
        Self {
            file,
            pricing,
            capture: Mutex::new(Capture {
                totals,
                ..Default::default()
            }),
            weekly: Mutex::new(weekly::Tracker::new(now_ms())),
        }
    }

    pub(in crate::auth::local_accounts) fn snapshot(
        &self,
        store: &Store,
        now: u64,
    ) -> EconomicsSnapshot {
        self.collect(store, now, false)
    }

    pub(super) fn observe(&self, id: Uuid, binding: Uuid, event: &UsageEvent) {
        let catalog = self.pricing.as_ref().map(PricingCatalogLoader::snapshot);
        let catalog = catalog.as_deref().unwrap_or(&EMPTY_PRICES);
        if let Some(sample) = value_send(event, catalog) {
            self.record(id, binding, event, sample);
        }
    }

    fn record(&self, id: Uuid, binding: Uuid, event: &UsageEvent, sample: PricedSend) {
        let mut capture = mutex(&self.capture);
        if !capture.remember_attempt(event) {
            return;
        }
        let at = now_ms();
        if let Some(usage) = sample.estimate {
            capture.estimates.record(binding, at, event, usage);
        }
        let entry = capture.totals.entry(id).or_default();
        if let Some(value) = sample.value {
            entry.value.get_or_insert_default().merge(value);
        }
        entry.incomplete |= sample.incomplete;
        capture.dirty = true;
        if capture.pending.len() == MAX_PENDING_SENDS
            && let Some(old) = capture.pending.pop_front()
        {
            capture.dropped_through = capture.dropped_through.max(old.at);
        }
        capture.pending.push_back(weekly::Send {
            binding,
            at,
            cost: sample.weekly_cost,
            revision: sample.revision,
        });
    }

    // The inventory lock keeps the quota window and its attribution in the
    // same snapshot, including immediately after a refresh or route change.
    fn collect(&self, store: &Store, now: u64, background: bool) -> EconomicsSnapshot {
        let inputs = weekly::Inputs::from_store(store, now);
        let existing = background.then(|| {
            store
                .accounts
                .iter()
                .map(|row| row.id)
                .collect::<HashSet<_>>()
        });
        let (totals, pending, dropped_through) = {
            let mut capture = mutex(&self.capture);
            capture.estimates.expire(now);
            if let Some(existing) = existing {
                let count = capture.totals.len();
                capture.totals.retain(|id, _| existing.contains(id));
                capture.dirty |= capture.totals.len() != count;
            }
            let totals = if background {
                Totals::new()
            } else {
                capture.totals.clone()
            };
            (
                totals,
                std::mem::take(&mut capture.pending),
                capture.dropped_through,
            )
        };
        let pricing = self.pricing.as_ref().map(PricingCatalogLoader::snapshot);
        let revision = pricing
            .as_ref()
            .and_then(|catalog| catalog.revision.as_deref());
        let forecasts = mutex(&self.weekly).update(inputs, pending, dropped_through, revision, now);
        EconomicsSnapshot { totals, forecasts }
    }

    pub(super) fn start(workspace: &Arc<Workspace>) {
        let workspace = Arc::downgrade(workspace);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            while let Some(workspace) = {
                tick.tick().await;
                workspace.upgrade()
            } {
                let economics = &workspace.pool.economics;
                {
                    let Ok(store) = workspace.store.lock() else {
                        break;
                    };
                    economics.collect(&store, now_ms(), true);
                }
                let economics = economics.clone();
                drop(workspace);
                let _ = tokio::task::spawn_blocking(move || economics.flush()).await;
            }
        });
    }

    fn flush(&self) {
        let Some(path) = &self.file else { return };
        let totals = {
            let mut capture = mutex(&self.capture);
            if !std::mem::take(&mut capture.dirty) {
                return;
            }
            capture.totals.clone()
        };
        if write_totals(path, &totals).is_err() {
            mutex(&self.capture).dirty = true;
        }
    }
}

impl Drop for Economics {
    fn drop(&mut self) {
        self.flush();
    }
}

struct PricedSend {
    value: Option<UsageValue>,
    estimate: Option<ApiEquivalentUsage>,
    incomplete: bool,
    weekly_cost: Option<u64>,
    revision: Option<String>,
}

fn value_send(event: &UsageEvent, catalog: &PricingCatalog) -> Option<PricedSend> {
    if event.attempt == 0 || event.is_request_completion() {
        return None;
    }
    let outcome = event
        .routing
        .as_ref()
        .and_then(|routing| routing.attempt_outcome);
    let measured = [event.input_tokens, event.output_tokens, event.total_tokens]
        .iter()
        .any(Option::is_some)
        || event.image_usage.is_some();
    // An incomplete generation can consume quota even when no counters are returned.
    let may_have_usage = event.success
        || event.error_category.as_deref() == Some(error_codes::RESPONSE_INCOMPLETE)
        || matches!(
            outcome,
            Some(
                AttemptOutcome::Completed
                    | AttemptOutcome::ToolDiscovery
                    | AttemptOutcome::ExecutionUncertain
                    | AttemptOutcome::ClientDisconnected
            )
        );
    if !measured && !may_have_usage {
        return None;
    }
    let usage = ApiEquivalentUsage::from_reported_tokens(
        event.input_tokens,
        event.cached_input_tokens,
        event.cache_write_input_tokens,
        event.cache_write_ttl.as_deref(),
        event.output_tokens,
        event.total_tokens,
    )
    .with_observed_rates(event.applied_service_tier.as_deref(), event.input_tokens);
    let resolver = CatalogPriceResolver::new(catalog, &PRICE_CONTEXT);
    let id = event.account_id.as_deref().unwrap_or_default();
    let model = event
        .resolved_model
        .as_deref()
        .or(event.requested_model.as_deref());
    let image = event.image_usage.is_some() || model.is_some_and(is_image_model_id);
    let complete_text = !image
        && matches!(
            (event.input_tokens, event.cached_input_tokens, event.output_tokens),
            (Some(input), Some(cached), Some(output))
                if input.checked_sub(cached).is_some_and(|remaining| remaining >= event.cache_write_input_tokens.unwrap_or_default())
                    && input.checked_add(output).is_some_and(|count| event.total_tokens.is_none_or(|total| count == total))
        );
    let value = measured
        .then(|| {
            if image {
                let empty = Default::default();
                resolver
                    .estimate_image_breakdown(
                        "account",
                        id,
                        model,
                        usage,
                        event.image_usage.as_ref().unwrap_or(&empty),
                    )
                    .0
            } else {
                resolver.estimate("account", id, model, usage)
            }
        })
        .filter(|value| complete_text || *value != UsageValue::default());
    let weekly_cost = value
        .filter(|value| complete_text && value.unpriced_tokens == 0)
        .map(|value| value.micro_usd);
    Some(PricedSend {
        estimate: (complete_text
            && event.is_natural_account_use()
            && matches!(outcome, None | Some(AttemptOutcome::Completed)))
        .then_some(usage),
        value,
        weekly_cost,
        incomplete: value.is_none()
            || if image {
                event.image_usage.is_none()
            } else {
                !complete_text
            },
        revision: catalog.revision.clone(),
    })
}

fn read_totals(path: &Path) -> Result<Totals, ()> {
    if path
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(Totals::new());
    }
    let data = crate::vault::read_private(path, SUMMARY_LIMIT).map_err(|_| ())?;
    parse_totals(&data)
}

fn parse_totals(bytes: &[u8]) -> Result<Totals, ()> {
    serde_json::from_slice(bytes).map_err(|_| ())
}

pub(in crate::auth::local_accounts) fn valid_summary(bytes: &[u8]) -> bool {
    bytes.len() <= SUMMARY_LIMIT && parse_totals(bytes).is_ok()
}

fn write_totals(path: &Path, totals: &Totals) -> Result<(), ()> {
    let data = serde_json::to_vec(totals).map_err(|_| ())?;
    if data.len() > SUMMARY_LIMIT {
        return Err(());
    }
    crate::vault::write_private(path, &data, AllowOverwrite).map_err(|_| ())
}

#[cfg(test)]
mod tests;
