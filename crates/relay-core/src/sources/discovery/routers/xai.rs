use super::*;
use crate::{ApiModelPriceOverride, pricing::TokenRateSet};

/// xAI quotes integer USD cents per 100 million tokens. One such unit
/// is exactly 100 microUSD per million; never round an invalid price.
fn price(row: &Value) -> Option<ApiModelPriceOverride> {
    if !row["image_price"].is_null()
        || !row["pricing"].is_null() && !row["pricing"].as_array().is_some_and(Vec::is_empty)
    {
        return None;
    }
    let rate = |key: &str| row[key].as_u64()?.checked_mul(100);
    let optional = |key: &str| match row.get(key) {
        None | Some(Value::Null) => Some(None),
        _ => rate(key).map(Some),
    };
    let mut quote = ApiModelPriceOverride {
        input_micro_usd_per_million: rate("prompt_text_token_price")?,
        output_micro_usd_per_million: rate("completion_text_token_price")?,
        cached_input_micro_usd_per_million: optional("cached_prompt_text_token_price")?,
        ..Default::default()
    };
    let long = |key: &str| Some(optional(key)?.filter(|&n| n != 0));
    let rates = TokenRateSet {
        input: long("prompt_text_token_price_long_context")?,
        cache_read: long("cached_prompt_text_token_price_long_context")?,
        output: long("completion_text_token_price_long_context")?,
        ..TokenRateSet::EMPTY
    };
    if !rates.is_empty() {
        // Normalize the provider's first long input to the last short input.
        let after = row["long_context_threshold"].as_u64()?.checked_sub(1)?;
        quote
            .extra_schedules_mut()
            .set_standard_after(after, rates)?;
    }
    quote.is_valid().then_some(quote)
}

pub(super) fn project(payload: &mut Value, now: u64) -> Result<Vec<ModelEndpointCapability>> {
    let invalid = || Error::InvalidUpstreamResponse("invalid xAI model list");
    let rows = payload
        .get_mut("data")
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid)?;
    let mut observations = Vec::new();
    for row in rows {
        if row["object"] != "model" || row["owned_by"] != "xai" {
            continue;
        }
        if let Some(quote) = price(row) {
            row["pricing"] = serde_json::to_value(quote).map_err(|_| invalid())?;
        }
        let efforts = canonicalize_known_reasoning_levels(
            row.pointer("/capabilities/reasoning_effort")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
        if !efforts.is_empty() {
            observations.push(ModelEndpointCapability {
                model_id: row["id"].as_str().ok_or_else(invalid)?.trim().to_owned(),
                upstream_wire_api: WireApi::Responses,
                status: CapabilityStatus::Unknown,
                origin: CapabilityOrigin::Catalog,
                checked_at_ms: now,
                features: [(ProtocolFeature::Reasoning, CapabilityStatus::Declared)].into(),
                reasoning_efforts: efforts,
                token_limits: ModelTokenLimits::from_catalog(row),
                service_tiers: None,
            });
        }
    }
    Ok(observations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::discovery::detected_model_price;
    use serde_json::json;

    #[test]
    fn cents_per_hundred_million_are_bound_to_the_exact_catalog_and_context_boundary() {
        let row = json!({
            "id":"example","object":"model","owned_by":"xai","context_length":256000,
            "prompt_text_token_price":12500,"cached_prompt_text_token_price":2000,
            "completion_text_token_price":25000,"capabilities":{"reasoning_effort":["low","high"]}
        });
        let mut page = json!({"data":[row]});
        let project = |origin: &str, page: &mut Value| {
            super::super::project(&Url::parse(origin).unwrap(), page, 7).unwrap()
        };
        for origin in [
            "https://api.x.ai.example/v1",
            "http://api.x.ai/v1",
            "https://api.x.ai/custom",
        ] {
            assert!(project(origin, &mut page).is_empty());
            assert!(detected_model_price(&page["data"][0]).is_none());
        }
        for root in ["https://api.x.ai/v1", "https://us.api.x.ai/v1/"] {
            let mut payload = page.clone();
            let observed = project(root, &mut payload);
            assert_eq!(observed[0].reasoning_efforts, ["low", "high"]);
            assert_eq!(observed[0].status, CapabilityStatus::Unknown);
            assert_eq!(observed[0].token_limits.context, Some(256000));
            let rates = detected_model_price(&payload["data"][0]).unwrap();
            assert_eq!(rates.input_micro_usd_per_million, 1_250_000);
            assert_eq!(rates.cached_input_micro_usd_per_million, Some(200_000));
            assert_eq!(rates.output_micro_usd_per_million, 2_500_000);
        }
        let item = &mut page["data"][0];
        item["prompt_text_token_price_long_context"] = 40000.into();
        item["cached_prompt_text_token_price_long_context"] = 0.into();
        item["long_context_threshold"] = 127999.into();
        assert!(price(item).is_none());
        item["long_context_threshold"] = 128000.into();
        let mut projected = json!({"data":[&*item]});
        project("https://api.x.ai/v1", &mut projected);
        let quote = detected_model_price(&projected["data"][0]).unwrap();
        assert!(quote.above_128k.inclusive);
        let token = crate::pricing::TokenPrice::from(quote);
        assert!(
            token
                .context_rates()
                .iter()
                .any(|(n, rates)| *n == 127999 && rates.inclusive)
        );
        for (n, expected) in [
            (127999, 1_250_000),
            (128000, 4_000_000),
            (128001, 4_000_000),
        ] {
            let band = crate::usage::UsageContextBand::from_input_tokens(Some(n));
            let rates = token.rates_for(crate::usage::UsagePriceClass::Standard, band);
            assert_eq!(rates.input, Some(expected));
            assert_eq!(rates.cache_read, Some(200_000));
            assert_eq!(rates.output, Some(2_500_000));
        }
        item["long_context_threshold"] = 128001.into();
        let quote = price(item).unwrap();
        assert!(!quote.above_128k.inclusive);
        assert_eq!(quote.above_128k.standard.input, Some(4_000_000));
        assert_eq!(quote.above_128k.standard.cache_read, None);
        let mut projected = json!({"data":[&*item]});
        project("https://api.x.ai/v1", &mut projected);
        assert_eq!(detected_model_price(&projected["data"][0]), Some(quote));
        item["completion_text_token_price"] = u64::MAX.into();
        assert!(price(item).is_none());
    }

    #[test]
    fn text_catalog_projection_does_not_consume_image_tiers_or_flatten_unrepresentable_prices() {
        let mut page = json!({"data":[
            {"object":"model","owned_by":"xai","id":"image","prompt_text_token_price":null,
             "image_price":5000000,"pricing":[{"quality":"medium","price_per_image":5000000}]},
            {"object":"model","owned_by":"xai","id":"tiered","prompt_text_token_price":10000,
             "completion_text_token_price":20000,"prompt_text_token_price_long_context":25000,
             "long_context_threshold":127999}
        ]});
        let original = page.clone();
        project(&mut page, 17).unwrap();
        assert_eq!(page, original);
        assert!(
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| detected_model_price(r).is_none())
        );
    }
}
