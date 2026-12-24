use crate::{
    ApiModelPriceOverride, WireApi,
    pricing::{TokenRateSet, decimal_to_scaled_allow_zero},
};
use serde_json::Value;

/// Hosted publishes exact customer USD per million, not USD per token. A
/// positive price below the meter's precision must not turn into free usage.
fn micro_usd(value: &Value) -> Option<u64> {
    let text = value.as_str()?;
    let rate = decimal_to_scaled_allow_zero(text, 1_000_000).ok()?;
    (rate != 0 || text.bytes().all(|b| matches!(b, b'0' | b'.'))).then_some(rate)
}

fn rates(terms: &Value, wire: &str, base: bool) -> Option<TokenRateSet> {
    let mut rates = TokenRateSet::EMPTY;
    for (field, value) in terms.as_object()? {
        let slot = match field.as_str() {
            "bands" if base => continue,
            "input" => &mut rates.input,
            "output" => &mut rates.output,
            "cached" => &mut rates.cache_read,
            key => {
                rates
                    .write_windows_mut(WireApi::from_storage_value(wire)?)?
                    .into_iter()
                    .find(|(name, _)| *name == key)?
                    .1
            }
        };
        *slot = Some(micro_usd(value)?);
    }
    (!rates.is_empty()).then_some(rates)
}

pub(super) fn price(terms: &Value, wire: Option<&Value>) -> Option<ApiModelPriceOverride> {
    // The key catalog omits wire_api for Responses only.
    let wire = match wire {
        None => "responses",
        Some(value) => value.as_str()?,
    };
    let base = rates(terms, wire, true)?;
    let mut price = ApiModelPriceOverride {
        input_micro_usd_per_million: base.input?,
        output_micro_usd_per_million: base.output?,
        cached_input_micro_usd_per_million: Some(base.cache_read?),
        cache_write_5m_micro_usd_per_million: base.cache_write_5m,
        cache_write_1h_micro_usd_per_million: base.cache_write_1h,
        cache_write_30m_micro_usd_per_million: base.cache_write_30m,
        cache_write_12h_micro_usd_per_million: base.cache_write_12h,
        ..Default::default()
    };
    if let Some(bands) = terms.get("bands") {
        let mut schedules = price.extra_schedules_mut();
        let mut previous = 0;
        for band in bands.as_array()? {
            let after = band.get("after")?.as_u64()?;
            if after <= previous {
                return None;
            }
            // Never flatten a tariff or move a boundary to the nearest usage bucket.
            schedules.set_standard_after(after, rates(band.get("rates")?, wire, false)?)?;
            previous = after;
        }
    }
    price.is_valid().then_some(price)
}

#[cfg(test)]
mod tests {
    use super::super::detected_model_price;
    use crate::{
        pricing::TokenPrice,
        usage::{UsageContextBand, UsagePriceClass},
    };
    use serde_json::json;

    #[test]
    fn window_terms_round_trip_only_on_their_own_wire() {
        use crate::{WireApi, pricing::TokenRateSet};
        let prices = TokenRateSet {
            cache_write: Some(900),
            cache_write_30m: Some(0),
            cache_write_1h: Some(250_000),
            ..TokenRateSet::EMPTY
        };
        for (wire, terms, expected) in [
            (WireApi::Responses, json!({"short":"0"}), [Some(0), None]),
            (
                WireApi::Messages,
                json!({"long":"0.25"}),
                [None, Some(250_000)],
            ),
        ] {
            let windows = prices.write_windows(wire).unwrap();
            assert_eq!(windows.map(|(_, rate)| rate), expected);
            let parsed = super::rates(&terms, wire.as_str(), true).unwrap();
            assert_eq!(parsed.write_windows(wire), Some(windows));
            assert_eq!(parsed.cache_write, None);
        }
        assert_eq!(prices.write_windows(WireApi::Gemini), None);
        assert_eq!(super::rates(&json!({"short":"0"}), "unknown", true), None);
    }

    #[test]
    fn hosted_customer_rates_use_the_published_band_and_wire_not_the_reference() {
        let mut model = json!({
            "pricing":{"inputMicroUsdPerMillion":8000000,"outputMicroUsdPerMillion":40000000},
            "context_tariff":{"revision":"7","usd_per_million":{
                "input":"0.200000000000","output":"1.000000000000","cached":"0.01",
                "short":"0","long":"0.25",
                "bands":[{"after":128000,"rates":{"cached":"0"}},
                         {"after":272000,"rates":{"input":"0.4","long":"0.375"}}]
            }}
        });
        let price = TokenPrice::from(detected_model_price(&model).unwrap());
        let at = |n| {
            price.rates_for(
                UsagePriceClass::Standard,
                UsageContextBand::from_input_tokens(Some(n)),
            )
        };
        assert_eq!(at(128_000).cache_read, Some(10_000));
        assert_eq!(at(272_000).cache_read, Some(0));
        assert_eq!(at(272_000).input, Some(200_000));
        assert_eq!(at(272_001).input, Some(400_000));
        assert_eq!(at(272_001).output, Some(1_000_000));
        assert_eq!(at(272_001).cache_read, Some(10_000));
        assert_eq!(at(272_001).cache_write_30m, Some(0));
        assert_eq!(at(272_001).cache_write_12h, Some(375_000));
        assert_eq!(at(272_001).cache_write_1h, None);
        model["wire_api"] = json!("messages");
        let messages = detected_model_price(&model).unwrap();
        assert_eq!(messages.cache_write_5m_micro_usd_per_million, Some(0));
        assert_eq!(messages.cache_write_1h_micro_usd_per_million, Some(250_000));
        assert_eq!(messages.cache_write_12h_micro_usd_per_million, None);
        assert_eq!(messages.above_272k.standard.cache_write_1h, Some(375_000));
    }

    #[test]
    fn first_long_input_is_preserved_across_catalog_and_sale_quotes() {
        use crate::pricing::{AccountSalePricing, PoolSaleDiscounts, SalePriceTier};
        let model = json!({"context_tariff":{"usd_per_million":{
            "input":"1","output":"5","cached":"0",
            "bands":[{"after":127999,"rates":{"input":"3"}}]
        }}});
        let price = TokenPrice::from(detected_model_price(&model).unwrap());
        let sales = AccountSalePricing::default();
        let pool = PoolSaleDiscounts::default();
        for (n, expected) in [
            (127_999, 1_000_000),
            (128_000, 3_000_000),
            (128_001, 3_000_000),
        ] {
            let rates = sales.rates(&pool, "model", Some(price), SalePriceTier::Standard, n);
            assert_eq!(rates.input, Some(expected));
        }
    }

    #[test]
    fn unrepresentable_hosted_tariffs_are_not_advertised_as_flat_prices() {
        for bands in [
            json!([{"after":123456,"rates":{"input":"1"}}]),
            json!([{"after":128000,"rates":{"input":"0.000000000001"}}]),
            json!([{"after":128000,"rates":{"input":"oops"}}]),
            json!([{"after":128000,"rates":{}}]),
            json!([{"after":128000,"rates":{"input":"1"}},{"after":128000,"rates":{"input":"2"}}]),
            json!([{"after":127999,"rates":{"input":"1"}},{"after":128000,"rates":{"input":"2"}}]),
        ] {
            let model = json!({"context_tariff":{"usd_per_million":{
                "input":"1","output":"5","cached":"0","bands":bands
            }}});
            assert!(detected_model_price(&model).is_none());
        }
    }
}
