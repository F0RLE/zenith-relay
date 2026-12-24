use super::super::sale_pricing::{Groups, Scope};
use super::{
    ApiEquivalentUsage, Arc, Economics, PricingCatalogLoader, Store, UsageEvent, Uuid, VecDeque,
    mutex,
};
use crate::auth::local_accounts::store::SaleDiscounts;
use std::collections::HashMap;
use zenith_relay_core::{
    is_valid_model_id, model_id_key, pricing::SalePriceTier, usage::UsagePriceClass,
};

const WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
const LIMIT: usize = 1_000;

#[derive(Clone)]
struct Entry {
    at: u64,
    binding: Uuid,
    model: Arc<str>,
    usage: ApiEquivalentUsage,
}

// Only the in-memory sample, never the persisted API-equivalent totals.
#[derive(Default)]
pub(super) struct Sample(VecDeque<Entry>);

impl Sample {
    pub(super) fn record(
        &mut self,
        binding: Uuid,
        at: u64,
        event: &UsageEvent,
        usage: ApiEquivalentUsage,
    ) {
        let Some(model) = event
            .resolved_model
            .as_deref()
            .or(event.requested_model.as_deref())
            .filter(|m| is_valid_model_id(m) && !m.contains('*'))
        else {
            return;
        };
        if self.0.len() == LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(Entry {
            at,
            binding,
            model: model_id_key(model).into(),
            usage,
        });
    }

    pub(super) fn expire(&mut self, now: u64) {
        while self
            .0
            .front()
            .is_some_and(|entry| now.saturating_sub(entry.at) > WINDOW_MS)
        {
            self.0.pop_front();
        }
    }
}

impl Economics {
    pub(in super::super) fn compare_discounts(
        &self,
        store: &Store,
        groups: &Groups,
        scope: &Scope,
        proposal: &SaleDiscounts,
        now: u64,
    ) -> (usize, u128, u128) {
        let entries = {
            let capture = mutex(&self.capture);
            capture
                .estimates
                .0
                .iter()
                .filter(|e| e.at <= now && now - e.at <= WINDOW_MS)
                .cloned()
                .collect::<Vec<_>>()
        };
        let members: HashMap<_, _> = store
            .accounts
            .iter()
            .filter(|a| a.trash.is_none() && a.operating.in_pool)
            .map(|a| (a.operating.binding, &a.operating.member_rules.sale_pricing))
            .collect();
        let catalog = self.pricing.as_ref().map(PricingCatalogLoader::snapshot);
        let mut references = HashMap::new();
        let mut count = 0;
        let mut previous = 0;
        let mut proposed = 0;
        for entry in &entries {
            let Some(pricing) = members.get(&entry.binding) else {
                continue;
            };
            let tier = match entry.usage.price_class {
                UsagePriceClass::Standard => SalePriceTier::Standard,
                UsagePriceClass::Flex => SalePriceTier::Flex,
                UsagePriceClass::Priority => SalePriceTier::Priority,
                UsagePriceClass::Ultrafast => SalePriceTier::Ultrafast,
                UsagePriceClass::Unknown => continue,
            };
            let Some((reference, current, changed)) =
                references.entry(&entry.model).or_insert_with(|| {
                    let group = groups.get(entry.model.as_ref())?;
                    if !scope.includes(&entry.model, group) {
                        return None;
                    }
                    let quote = catalog.as_ref().and_then(|prices| {
                        prices.resolve_account(&entry.model, Some("openai")).quote
                    });
                    Some((
                        quote,
                        store
                            .model_order
                            .sale_discounts
                            .for_model(&entry.model, group),
                        proposal.for_model(&entry.model, group),
                    ))
                })
            else {
                continue;
            };
            let quote = |discounts| {
                entry.usage.estimated_micro_usd(pricing.rates(
                    discounts,
                    &entry.model,
                    *reference,
                    tier,
                    entry.usage.input_tokens.unwrap_or_default(),
                ))
            };
            if let (Some(old), Some(new)) = (quote(current), quote(changed)) {
                count += 1;
                previous += u128::from(old);
                proposed += u128::from(new);
            }
        }
        (count, previous, proposed)
    }
}
