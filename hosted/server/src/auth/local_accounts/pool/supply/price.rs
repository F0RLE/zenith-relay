use crate::accounting::Rate;
use serde_json::{Value, json};
use zenith_relay_core::{
    WireApi,
    pricing::{AccountSalePricing, PoolSaleDiscounts, PricingCatalog, SalePriceTier, TokenRateSet},
};

fn rates(prices: TokenRateSet, protocol: WireApi) -> Option<Value> {
    let values = [prices.input?, prices.cache_read?, prices.output?].map(Rate::from_micro_usd);
    if !values.into_iter().all(Rate::fits_text_catalog) {
        return None;
    }
    let [input, cached, output] = values;
    let mut result = json!({ "input": input, "cached": cached, "output": output });
    for (key, price) in prices.write_windows(protocol)? {
        if let Some(price) = price {
            let rate = Rate::from_micro_usd(price);
            if !rate.fits_text_catalog() {
                return None;
            }
            result[key] = json!(rate);
        }
    }
    Some(result)
}

pub(super) fn terms(
    prices: &AccountSalePricing,
    fallback: &PoolSaleDiscounts,
    model: &str,
    pricing: Option<&PricingCatalog>,
    now: u64,
    protocol: WireApi,
) -> Option<Value> {
    let reference = super::sale_pricing::reference(pricing, model);
    // Stale references can still describe the catalog's context thresholds,
    // but cannot fill a missing rate. Explicit prices remain usable offline.
    let fresh = super::sale_pricing::fresh(pricing, now);
    let tier = SalePriceTier::Standard;
    let quote = |input| {
        let quoted = rates(
            prices.rates(fallback, model, reference, tier, input),
            protocol,
        )?;
        if !fresh
            && reference.is_some()
            && rates(prices.rates(fallback, model, None, tier, input), protocol)? != quoted
        {
            return None;
        }
        Some(quoted)
    };
    let mut base = quote(0)?;
    let thresholds = prices.context_thresholds(model, reference, tier);
    // Matches the local Responses binding in activate_local_account_supply.
    let limit = 1_048_576 + 4096;
    let mut bands = Vec::new();
    let mut previous = base.clone();
    for after in thresholds.into_iter().filter(|n| *n < limit) {
        let current = quote(after + 1)?;
        // Hosted bands overlay the base. Do not silently inherit a price
        // removed from a later band or publish a window with no base price.
        if ["short", "long"]
            .iter()
            .any(|key| current.get(key).is_some() != base.get(key).is_some())
        {
            return None;
        }
        if previous != current {
            bands.push(json!({"after":after, "rates":current}));
            previous = current;
        }
    }
    if bands.len() > 8 {
        return None;
    }
    if !bands.is_empty() {
        base["bands"] = Value::Array(bands);
    }
    Some(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_keeps_only_windows_priced_for_the_adapter() {
        let prices = TokenRateSet {
            input: Some(1),
            output: Some(1),
            cache_read: Some(0),
            cache_write_30m: Some(0),
            cache_write_1h: Some(123),
            ..Default::default()
        };
        let responses = rates(prices, WireApi::Responses).unwrap();
        assert_eq!(responses["short"], "0.000000000000");
        assert!(responses.get("long").is_none());
        let messages = rates(prices, WireApi::Messages).unwrap();
        assert!(messages.get("short").is_none());
        assert_eq!(messages["long"], "0.000123000000");
    }

    #[test]
    fn no_guessed_cache_rate_and_manual_thresholds_survive_exact_conversion() {
        let mut pricing = AccountSalePricing::default();
        let base = TokenRateSet {
            input: Some(999_999),
            output: Some(2_000_001),
            ..Default::default()
        };
        let set = |pricing: &mut AccountSalePricing, after, rate| {
            pricing
                .models
                .entry("test".into())
                .or_default()
                .tiers
                .entry(SalePriceTier::Standard)
                .or_default()
                .insert(after, rate);
        };
        set(&mut pricing, 0, base);
        let quote = |pricing: &AccountSalePricing| {
            terms(
                pricing,
                &Default::default(),
                "test",
                None,
                0,
                WireApi::Responses,
            )
        };
        assert_eq!(quote(&pricing), None);
        let base = TokenRateSet {
            cache_read: Some(0),
            ..base
        };
        set(&mut pricing, 0, base);
        set(
            &mut pricing,
            128_000,
            TokenRateSet {
                output: Some(3_000_001),
                ..base
            },
        );
        let result = quote(&pricing).unwrap();
        assert_eq!(result["input"], "0.999999000000");
        assert_eq!(result["cached"], "0.000000000000");
        assert_eq!(result["bands"][0]["after"], 128_000);
        assert_eq!(result["bands"][0]["rates"]["output"], "3.000001000000");
    }
}
