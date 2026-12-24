//! Standard, base-context prices for the owner table. Only the inherited
//! components move when the owner previews a group or model discount.
use super::{SalePriceTier, Serialize, Store, TokenRateSet, member_rules, model_id_key};
use crate::auth::local_accounts::store::Account;
use std::collections::BTreeMap;
use zenith_relay_core::pricing::{AccountSalePricing, TokenPrice};

pub(super) type Bands = BTreeMap<String, Band>;

#[derive(Default, Serialize)]
pub(super) struct Band {
    account_supply: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<TokenRateSet>,
    inherited: TokenRateSet,
    minimum: TokenRateSet,
    maximum: TokenRateSet,
}

pub(super) struct MemberBase {
    pub(super) discount_bps: Option<u16>,
    pub(super) inherited: Option<TokenRateSet>,
    fixed: TokenRateSet,
}

impl MemberBase {
    pub(super) fn new(
        prices: &AccountSalePricing,
        key: &str,
        reference: Option<TokenPrice>,
    ) -> Self {
        let discount_bps = prices
            .models
            .get(key)
            .and_then(|price| price.discount_bps)
            .or(prices.discount_bps);
        let rates =
            |quote| prices.rates(&Default::default(), key, quote, SalePriceTier::Standard, 0);
        // An explicit account discount (including zero) fixes the entire quote.
        // Without one, pricing with no reference yields just the manual cells.
        let fixed = rates(reference.filter(|_| discount_bps.is_some()));
        let inherited = discount_bps.is_none().then(|| {
            let mut base = rates(reference);
            for (rate, manual) in base.components_mut().into_iter().zip(fixed.components()) {
                if manual.is_some() {
                    *rate = None;
                }
            }
            base
        });
        Self {
            discount_bps,
            inherited,
            fixed,
        }
    }
}

impl Band {
    fn add(&mut self, member: MemberBase) {
        if let Some(base) = member.inherited {
            self.inherited = self.inherited.overlay(base);
        }
        for ((low, high), price) in self
            .minimum
            .components_mut()
            .into_iter()
            .zip(self.maximum.components_mut())
            .zip(member.fixed.components())
        {
            if let Some(price) = price {
                *low = Some(low.unwrap_or(price).min(price));
                *high = Some(high.unwrap_or(price).max(price));
            }
        }
    }
}

// The same configured participants as the detail cards, including paused
// members. A quota refresh or rotation must not change the displayed tariff.
pub(super) fn members(store: &Store) -> impl Iterator<Item = &Account> {
    store
        .accounts
        .iter()
        .filter(|row| row.trash.is_none() && row.operating.in_pool && store.is_selected(row.id))
}

pub(super) fn summarize(
    store: &Store,
    bridge: bool,
    fresh: bool,
    reference: impl Fn(&str) -> Option<TokenPrice>,
) -> Bands {
    let mut models = BTreeMap::new();
    for member in members(store) {
        for model in member_rules::models(member) {
            if bridge && crate::inference::images::account::image_id(model) {
                continue;
            }
            let key = model_id_key(model);
            let enabled = super::eligibility::member_block(member, &key).is_none();
            let (id, prices, supported, account_supply) =
                models
                    .entry(key)
                    .or_insert((model, Vec::new(), false, false));
            if bridge && *id == model && super::super::supply::Bridge::text_entry(model) {
                *supported = true;
                *account_supply |= enabled;
            }
            prices.push(&member.operating.member_rules.sale_pricing);
        }
    }
    models
        .into_iter()
        .map(|(key, (model, prices, supported, account_supply))| {
            let quote = reference(model);
            let catalog = quote
                .filter(|_| fresh && supported)
                .map(|price| {
                    AccountSalePricing::default().rates(
                        &Default::default(),
                        &key,
                        Some(price),
                        SalePriceTier::Standard,
                        0,
                    )
                })
                .filter(|rates| {
                    rates.input.is_some() && rates.output.is_some() && rates.cache_read.is_some()
                });
            let mut band = Band {
                catalog,
                account_supply,
                ..Default::default()
            };
            for price in prices {
                band.add(MemberBase::new(price, &key, quote));
            }
            (key, band)
        })
        .collect()
}
