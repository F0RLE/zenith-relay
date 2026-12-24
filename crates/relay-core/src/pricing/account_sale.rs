use super::{TokenPrice, TokenRateSet};
use crate::{MAX_MODEL_LIST_LEN, is_valid_model_id, model_id_key, usage::UsagePriceClass};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PRICE_BANDS: usize = 8;
const MAX_THRESHOLD: u32 = 10_000_000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SalePriceTier {
    Standard,
    Flex,
    Priority,
    Ultrafast,
}

impl From<SalePriceTier> for UsagePriceClass {
    fn from(value: SalePriceTier) -> Self {
        match value {
            SalePriceTier::Standard => Self::Standard,
            SalePriceTier::Flex => Self::Flex,
            SalePriceTier::Priority => Self::Priority,
            SalePriceTier::Ultrafast => Self::Ultrafast,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountModelPrice {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_bps: Option<u16>,
    /// Within a tier, key 0 is the base band. Nonzero keys are exclusive
    /// input-token thresholds, not context limits.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tiers: BTreeMap<SalePriceTier, BTreeMap<u32, TokenRateSet>>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountSalePricing {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_bps: Option<u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, AccountModelPrice>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct PoolSaleDiscounts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_bps: Option<u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, u16>,
}

fn valid_key(key: &str) -> bool {
    is_valid_model_id(key) && !key.contains('*') && key == model_id_key(key)
}

fn valid_discount(bps: Option<u16>) -> bool {
    bps.is_none_or(|value| value <= 10_000)
}

impl PoolSaleDiscounts {
    pub fn is_empty(&self) -> bool {
        self.discount_bps.is_none() && self.models.is_empty()
    }

    pub fn is_valid(&self) -> bool {
        valid_discount(self.discount_bps)
            && self.models.len() <= MAX_MODEL_LIST_LEN
            && self
                .models
                .iter()
                .all(|(key, &bps)| valid_key(key) && bps <= 10_000)
    }
}

impl AccountSalePricing {
    pub fn is_empty(&self) -> bool {
        self.discount_bps.is_none() && self.models.is_empty()
    }

    pub fn is_valid(&self) -> bool {
        valid_discount(self.discount_bps)
            && self.models.len() <= MAX_MODEL_LIST_LEN
            && self.models.iter().all(|(key, model)| {
                valid_key(key)
                    && valid_discount(model.discount_bps)
                    && model.tiers.values().all(|bands| {
                        (1..=MAX_PRICE_BANDS).contains(&bands.len())
                            && bands.iter().all(|(&threshold, rates)| {
                                threshold <= MAX_THRESHOLD && !rates.is_empty() && rates.is_valid()
                            })
                    })
            })
    }

    /// All boundaries at which `rates` may change, including owner overrides.
    pub fn context_thresholds(
        &self,
        model: &str,
        reference: Option<TokenPrice>,
        tier: SalePriceTier,
    ) -> BTreeSet<u64> {
        let mut thresholds = BTreeSet::new();
        if let Some(reference) = reference {
            thresholds.extend(reference.context_rates().map(|(threshold, _)| threshold));
        }
        if let Some(bands) = self
            .models
            .get(&model_id_key(model))
            .and_then(|m| m.tiers.get(&tier))
        {
            thresholds.extend(bands.keys().copied().map(u64::from));
        }
        thresholds.remove(&0);
        thresholds
    }

    /// Selling quote, not official API-equivalent usage or a published tariff.
    pub fn rates(
        &self,
        pool: &PoolSaleDiscounts,
        model: &str,
        reference: Option<TokenPrice>,
        tier: SalePriceTier,
        input_tokens: u64,
    ) -> TokenRateSet {
        let key = model_id_key(model);
        let per_model = self.models.get(&key);
        let discount = per_model
            .and_then(|model| model.discount_bps)
            .or(self.discount_bps)
            .or_else(|| pool.models.get(&key).copied())
            .or(pool.discount_bps)
            .unwrap_or(0);
        let class = tier.into();
        let (official_threshold, official_rates) =
            reference.map_or((0, TokenRateSet::EMPTY), |price| {
                let base = price.rates_for(class, Default::default());
                price
                    .context_rates()
                    .into_iter()
                    .rev()
                    .filter(|(threshold, _)| input_tokens > *threshold)
                    .map(|(threshold, rates)| (threshold, rates.rates_for(class)))
                    .find(|(_, rates)| !rates.is_empty())
                    .map_or((0, base), |(threshold, rates)| {
                        (threshold, base.overlay(rates))
                    })
            });
        let manual = per_model
            .and_then(|model| model.tiers.get(&tier))
            .and_then(|bands| {
                bands.iter().rev().find(|entry| {
                    let threshold = u64::from(*entry.0);
                    threshold >= official_threshold && (threshold == 0 || input_tokens > threshold)
                })
            })
            .map_or(TokenRateSet::EMPTY, |(_, rates)| *rates);
        let mut discounted = official_rates;
        let factor = u64::from(10_000u16.saturating_sub(discount));
        for value in discounted.components_mut().into_iter().flatten() {
            *value = value.saturating_mul(factor).div_ceil(10_000);
        }
        discounted.overlay(manual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing::LongContextRates;

    #[test]
    fn discounts_do_not_stack_and_manual_zero_is_not_inheritance() {
        let pool = PoolSaleDiscounts {
            discount_bps: Some(500),
            models: [("model".into(), 2000)].into(),
        };
        let mut account = AccountSalePricing {
            discount_bps: Some(3000),
            models: [(
                "model".into(),
                AccountModelPrice {
                    discount_bps: Some(0),
                    tiers: [(
                        SalePriceTier::Standard,
                        [(
                            0,
                            TokenRateSet {
                                output: Some(0),
                                ..TokenRateSet::EMPTY
                            },
                        )]
                        .into(),
                    )]
                    .into(),
                },
            )]
            .into(),
        };
        let reference = Some(TokenPrice {
            input: 100,
            output: 200,
            ..Default::default()
        });
        let rates =
            |p: &AccountSalePricing| p.rates(&pool, "MODEL", reference, SalePriceTier::Standard, 1);
        assert_eq!(
            (
                rates(&account).input,
                rates(&account).output,
                rates(&account).cache_read
            ),
            (Some(100), Some(0), None)
        );
        account.models.get_mut("model").unwrap().discount_bps = None;
        assert_eq!(rates(&account).input, Some(70));
        account.discount_bps = None;
        assert_eq!(rates(&account).input, Some(80));
        assert_eq!(
            account
                .rates(&pool, "another", reference, SalePriceTier::Standard, 1)
                .input,
            Some(95)
        );
    }

    #[test]
    fn tiers_keep_separate_contexts_and_cache_lifetimes() {
        let reference = Some(TokenPrice {
            input: 10,
            output: 20,
            cache_write_5m: Some(12),
            cache_write_1h: Some(18),
            priority: TokenRateSet {
                input: Some(40),
                ..TokenRateSet::EMPTY
            },
            above_200k: LongContextRates {
                standard: TokenRateSet {
                    input: Some(100),
                    ..TokenRateSet::EMPTY
                },
                ..LongContextRates::EMPTY
            },
            ..Default::default()
        });
        let pricing = AccountSalePricing {
            models: [(
                "model".into(),
                AccountModelPrice {
                    tiers: [(
                        SalePriceTier::Standard,
                        [(
                            200_000,
                            TokenRateSet {
                                cache_write_1h: Some(200),
                                ..TokenRateSet::EMPTY
                            },
                        )]
                        .into(),
                    )]
                    .into(),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        };
        let pool = PoolSaleDiscounts::default();
        let quote = |tier, n| pricing.rates(&pool, "model", reference, tier, n);
        assert_eq!(quote(SalePriceTier::Standard, 200_000).input, Some(10));
        let above = quote(SalePriceTier::Standard, 200_001);
        assert_eq!(
            (above.input, above.cache_write_5m, above.cache_write_1h),
            (Some(100), Some(12), Some(200))
        );
        assert_eq!(quote(SalePriceTier::Priority, 200_001).input, Some(40));
        assert_eq!(quote(SalePriceTier::Flex, 200_001), TokenRateSet::EMPTY);
    }
}
