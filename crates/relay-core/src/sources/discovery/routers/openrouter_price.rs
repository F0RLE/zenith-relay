use super::{Value, catalog_rate};
use crate::{ApiModelPriceOverride, pricing::TokenRateSet};

// USD/token. Only a pure prompt-size condition maps to the retained usage
// buckets. A clock-based price, variable router or request fee is not flat.
fn rates(row: &Value, base: bool) -> Option<TokenRateSet> {
    let mut result = TokenRateSet::EMPTY;
    for (key, value) in row.as_object()? {
        let field = match key.as_str() {
            "prompt" => &mut result.input,
            "completion" => &mut result.output,
            "input_cache_read" => &mut result.cache_read,
            "input_cache_write" => &mut result.cache_write,
            "request" if catalog_rate(value, 1_000_000_000_000)? == 0 => continue,
            "request" => return None,
            "min_prompt_tokens" if !base => continue,
            // Other base units (e.g. images) do not describe text tokens.
            _ if base => continue,
            _ => return None,
        };
        *field = Some(catalog_rate(value, 1_000_000_000_000)?);
    }
    (!result.is_empty()).then_some(result)
}

pub(super) fn price(pricing: &Value) -> Option<ApiModelPriceOverride> {
    let base = rates(pricing, true)?;
    let mut quote = ApiModelPriceOverride {
        input_micro_usd_per_million: base.input?,
        output_micro_usd_per_million: base.output?,
        cached_input_micro_usd_per_million: base.cache_read,
        cache_write_micro_usd_per_million: base.cache_write,
        ..Default::default()
    };
    if let Some(overrides) = pricing.get("overrides").filter(|v| !v.is_null()) {
        let mut schedules = quote.extra_schedules_mut();
        for row in overrides.as_array()? {
            // Strictly above this many prompt tokens. The highest matching
            // threshold overlays the base, never another override.
            schedules.set_standard_after(row["min_prompt_tokens"].as_u64()?, rates(row, false)?)?;
        }
    }
    quote.is_valid().then_some(quote)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pricing::TokenPrice,
        sources::discovery::detected_model_price,
        usage::{UsageContextBand, UsagePriceClass},
    };
    use serde_json::json;

    #[test]
    fn exact_router_prices_preserve_boundaries_units_and_base_inheritance() {
        let mut page = json!({"data":[{"id":"org/example","pricing":{
            "prompt":"0.0000025","completion":"0.00001","request":"0",
            "input_cache_read":"0", "input_cache_write":"0.0000003",
            "overrides":[
                {"min_prompt_tokens":200000,"completion":"0.00002"},
                {"min_prompt_tokens":128000,"prompt":"0.000005","input_cache_read":"0.0000005"}
            ]
        }}]});
        let root = super::super::Url::parse(crate::providers::openrouter::API_ROOT).unwrap();
        super::super::project(&root, &mut page, 9).unwrap();
        let quote = TokenPrice::from(detected_model_price(&page["data"][0]).unwrap());
        for (n, input, read, output) in [
            (128000, 2_500_000, 0, 10_000_000),
            (128001, 5_000_000, 500_000, 10_000_000),
            (200000, 5_000_000, 500_000, 10_000_000),
            (200001, 2_500_000, 0, 20_000_000),
        ] {
            let band = UsageContextBand::from_input_tokens(Some(n));
            let rate = quote.rates_for(UsagePriceClass::Standard, band);
            assert_eq!(rate.input, Some(input));
            assert_eq!(rate.output, Some(output));
            assert_eq!(rate.cache_read, Some(read));
            assert_eq!(rate.cache_write, Some(300_000));
            assert_eq!(rate.cache_write_5m, None);
        }
    }

    #[test]
    fn unrepresentable_conditions_and_ambiguous_quotes_do_not_look_free() {
        let mut base = json!({"prompt":"0","completion":"0","request":"0.0"});
        assert_eq!(price(&base), Some(ApiModelPriceOverride::default()));
        for invalid in [
            json!({"prompt":"-1"}),
            json!({"completion":"1e-15"}),
            json!({"request":"0.000000001"}),
            json!({"overrides":{}}),
            json!({"overrides":[{"min_prompt_tokens":42,"prompt":"0.1"}]}),
            json!({"overrides":[{"min_prompt_tokens":100000,"prompt":"0","utc_days":[]}]}),
            json!({"overrides":[{"utc_start":30,"utc_end":60,"completion":"0"}]}),
            json!({"overrides":[{"min_prompt_tokens":200000,"prompt":"0"},
                {"min_prompt_tokens":200000,"prompt":"0.00001"}]}),
        ] {
            let mut example = base.clone();
            example
                .as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(price(&example).is_none());
        }
        base["prompt"] = "0e-12".into();
        assert!(price(&base).is_some());
        assert_eq!(catalog_rate(&json!(0.00000001), 1_000_000), None);
    }
}
