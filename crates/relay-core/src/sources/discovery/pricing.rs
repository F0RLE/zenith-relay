use crate::{
    ApiModelPriceOverride, pricing::PricingError, usd_per_request_to_micro_usd,
    usd_per_token_to_micro_usd_per_million,
};
use serde_json::Value;

mod hosted;

/// Explicit window prices carry their own TTL evidence. A compatible endpoint
/// does not assign another provider's retention policy to an untagged price.
pub(super) fn detected_model_price(model_record: &Value) -> Option<ApiModelPriceOverride> {
    if let Some(terms) = model_record.pointer("/context_tariff/usd_per_million") {
        return hosted::price(terms, model_record.get("wire_api"));
    }
    let pricing_record = model_record
        .get("pricing")
        .filter(|pricing_value| pricing_value.is_object());
    let input_price = token_price_component(
        model_record,
        pricing_record,
        &[
            "inputCostMicrousdPerMillion",
            "inputMicroUsdPerMillion",
            "input_cost_microusd_per_million",
            "input_micro_usd_per_million",
        ],
        &["inputCostPerToken", "input_cost_per_token", "prompt"],
    )?;
    let output_price = token_price_component(
        model_record,
        pricing_record,
        &[
            "outputCostMicrousdPerMillion",
            "outputMicroUsdPerMillion",
            "output_cost_microusd_per_million",
            "output_micro_usd_per_million",
        ],
        &["outputCostPerToken", "output_cost_per_token", "completion"],
    )?;
    // The API-equivalent meter is token based. Do not turn a request-priced
    // model into a misleading zero-cost token model.
    if input_price == 0
        && output_price == 0
        && request_price(model_record, pricing_record).is_some_and(|price| price > 0)
    {
        return None;
    }
    let cache_read_price = token_price_component(
        model_record,
        pricing_record,
        &[
            "cachedInputCostMicrousdPerMillion",
            "cachedInputMicroUsdPerMillion",
            "cached_input_cost_microusd_per_million",
            "cached_input_micro_usd_per_million",
        ],
        &[
            "cachedInputCostPerToken",
            "cached_input_cost_per_token",
            "input_cache_read",
        ],
    )
    .or_else(|| uniform_ttl_price(model_record, pricing_record, "promptCacheReadCostsByTtl"));
    let write_price = |ttl: &str| {
        token_price_component(
            model_record,
            pricing_record,
            &[
                &format!("cacheWrite{ttl}MicrousdPerMillion"),
                &format!("cacheWrite{ttl}MicroUsdPerMillion"),
                &format!("cache_write_{ttl}_microusd_per_million"),
                &format!("cache_write_{ttl}_micro_usd_per_million"),
            ],
            &[],
        )
        .or_else(|| {
            ttl_price(
                model_record,
                pricing_record,
                "promptCacheWriteCostsByTtl",
                ttl,
            )
        })
    };
    let mut price = ApiModelPriceOverride::from_optional_fields(
        Some(input_price),
        cache_read_price,
        write_price("5m"),
        write_price("1h"),
        Some(output_price),
    )
    .ok()
    .flatten()?;
    price.cache_write_30m_micro_usd_per_million = write_price("30m");
    price.cache_write_12h_micro_usd_per_million = write_price("12h");
    // Preserve a quoted generic rate independently, including an explicit zero.
    price.cache_write_micro_usd_per_million = token_price_component(
        model_record,
        pricing_record,
        &[
            "cacheWriteMicroUsdPerMillion",
            "cache_write_micro_usd_per_million",
            "cacheCreationInputCostMicrousdPerMillion",
            "cache_creation_input_cost_microusd_per_million",
        ],
        &[
            "cacheWriteCostPerToken",
            "cache_write_cost_per_token",
            "input_cache_write",
        ],
    );
    // Relay's explicit microUSD schedules can be supplied by a compatible
    // catalog too. Never infer tier multipliers from a provider/model name.
    let schedules = pricing_record.unwrap_or(model_record);
    let fields = price.extra_schedules_mut();
    read_schedules(schedules, fields.tiers)?;
    read_schedules(
        schedules,
        fields.contexts.map(|field| (field.json_field, field.rates)),
    )?;
    price.is_valid().then_some(price)
}

fn read_schedules<T: serde::de::DeserializeOwned, const N: usize>(
    schedules: &Value,
    fields: [(&str, &mut T); N],
) -> Option<()> {
    for (field, target) in fields {
        if let Some(schedule) = schedules.get(field) {
            *target = serde_json::from_value(schedule.clone()).ok()?;
        }
    }
    Some(())
}

/// Join complementary catalog evidence for the same model across bindings.
/// Required rates must agree; conflicting optional rates invalidate the quote.
pub(super) fn merge_route_model_price(
    mut left: ApiModelPriceOverride,
    mut right: ApiModelPriceOverride,
) -> Option<ApiModelPriceOverride> {
    if left.input_micro_usd_per_million != right.input_micro_usd_per_million
        || left.cached_input_micro_usd_per_million != right.cached_input_micro_usd_per_million
        || left.output_micro_usd_per_million != right.output_micro_usd_per_million
    {
        return None;
    }
    for (known, incoming) in [
        (
            &mut left.cache_write_micro_usd_per_million,
            right.cache_write_micro_usd_per_million,
        ),
        (
            &mut left.cache_write_5m_micro_usd_per_million,
            right.cache_write_5m_micro_usd_per_million,
        ),
        (
            &mut left.cache_write_1h_micro_usd_per_million,
            right.cache_write_1h_micro_usd_per_million,
        ),
        (
            &mut left.cache_write_30m_micro_usd_per_million,
            right.cache_write_30m_micro_usd_per_million,
        ),
        (
            &mut left.cache_write_12h_micro_usd_per_million,
            right.cache_write_12h_micro_usd_per_million,
        ),
    ] {
        merge_optional_rate(known, incoming)?;
    }
    let left_schedules = left.extra_schedules_mut();
    let right_schedules = right.extra_schedules_mut();
    merge_schedules(
        left_schedules.tiers.map(|(_, rates)| rates),
        right_schedules.tiers.map(|(_, rates)| rates),
    )?;
    merge_schedules(
        left_schedules.contexts.map(|field| field.rates),
        right_schedules.contexts.map(|field| field.rates),
    )?;
    Some(left)
}

fn merge_schedules<T: Copy + Default + Eq, const N: usize>(
    known: [&mut T; N],
    incoming: [&mut T; N],
) -> Option<()> {
    for (known, incoming) in known.into_iter().zip(incoming) {
        merge_optional_rate(known, *incoming)?;
    }
    Some(())
}

fn merge_optional_rate<T: Default + Eq>(known: &mut T, incoming: T) -> Option<()> {
    let empty = T::default();
    if *known == empty {
        *known = incoming;
    } else if incoming != empty && *known != incoming {
        return None;
    }
    Some(())
}

/// Read counters do not identify a retention window. Use a TTL map only when
/// every supplied rate agrees, including future windows and explicit zeroes.
fn uniform_ttl_price(
    model_record: &Value,
    pricing_record: Option<&Value>,
    field: &str,
) -> Option<u64> {
    let prices = model_record
        .get(field)
        .or_else(|| pricing_record.and_then(|pricing| pricing.get(field)))?
        .as_object()?;
    let mut rates = prices.values().map(unsigned_integer);
    let first = rates.next()??;
    rates.all(|rate| rate == Some(first)).then_some(first)
}

fn token_price_component(
    model: &Value,
    pricing: Option<&Value>,
    micro_usd_fields: &[&str],
    usd_per_token_fields: &[&str],
) -> Option<u64> {
    catalog_price(
        model,
        pricing,
        micro_usd_fields,
        usd_per_token_fields,
        usd_per_token_to_micro_usd_per_million,
    )
}

fn catalog_price(
    model: &Value,
    pricing: Option<&Value>,
    micro_usd_fields: &[&str],
    usd_fields: &[&str],
    convert_usd: impl Fn(&Value) -> Result<u64, PricingError>,
) -> Option<u64> {
    // Prefer exact microUSD fields, then decimal USD. Within either unit,
    // the model record wins over nested pricing; invalid aliases are skipped.
    let records = [Some(model), pricing];
    find_price_field(records, micro_usd_fields, unsigned_integer)
        .or_else(|| find_price_field(records, usd_fields, |value| convert_usd(value).ok()))
}

fn find_price_field(
    records: [Option<&Value>; 2],
    fields: &[&str],
    parse: impl Fn(&Value) -> Option<u64>,
) -> Option<u64> {
    records
        .into_iter()
        .flatten()
        .find_map(|record| fields.iter().find_map(|field| parse(record.get(*field)?)))
}

fn ttl_price(model: &Value, pricing: Option<&Value>, field: &str, ttl: &str) -> Option<u64> {
    model
        .get(field)
        .and_then(|ttl_prices| ttl_prices.get(ttl))
        .and_then(unsigned_integer)
        .or_else(|| {
            pricing
                .and_then(|pricing_value| pricing_value.get(field))
                .and_then(|ttl_prices| ttl_prices.get(ttl))
                .and_then(unsigned_integer)
        })
}

fn request_price(model: &Value, pricing: Option<&Value>) -> Option<u64> {
    catalog_price(
        model,
        pricing,
        &[
            "requestCostMicrousd",
            "requestCostMicroUsd",
            "request_cost_microusd",
            "request_micro_usd",
        ],
        &[
            "requestCostPerRequest",
            "request_cost_per_request",
            "request",
        ],
        usd_per_request_to_micro_usd,
    )
}

fn unsigned_integer(numeric_value: &Value) -> Option<u64> {
    numeric_value.as_u64().or_else(|| {
        numeric_value
            .as_str()
            .and_then(|number_text| number_text.trim().parse::<u64>().ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects_direct_microusd_catalog_prices() {
        let price = detected_model_price(&json!({
            "id": "zenith-model",
            "inputCostMicrousdPerMillion": 2_500_000,
            "cachedInputCostMicrousdPerMillion": 250_000,
            "cacheCreationInputCostMicrousdPerMillion": 3_125_000,
            "outputCostMicrousdPerMillion": 15_000_000,
        }));
        assert_eq!(
            price,
            Some(ApiModelPriceOverride {
                input_micro_usd_per_million: 2_500_000,
                cached_input_micro_usd_per_million: Some(250_000),
                cache_write_micro_usd_per_million: Some(3_125_000),
                cache_write_1h_micro_usd_per_million: None,
                output_micro_usd_per_million: 15_000_000,
                ..Default::default()
            })
        );
    }

    #[test]
    fn prefers_microusd_over_decimal_and_skips_invalid_token_price_aliases() {
        let price = detected_model_price(&json!({
            "inputCostMicrousdPerMillion": null,
            "inputMicroUsdPerMillion": "1",
            "inputCostPerToken": "0.000009",
            "outputCostPerToken": "0.000008",
            "cachedInputCostPerToken": "0",
            "pricing": {
                "inputCostMicrousdPerMillion": 2,
                "outputCostMicrousdPerMillion": 3,
                "input_cache_read": "0.000004"
            }
        }))
        .unwrap();

        assert_eq!(price.input_micro_usd_per_million, 1);
        assert_eq!(price.output_micro_usd_per_million, 3);
        assert_eq!(price.cached_input_micro_usd_per_million, Some(0));
    }

    #[test]
    fn detects_ttl_cache_prices_for_both_windows() {
        let price = detected_model_price(&json!({
            "id": "ttl-model",
            "inputCostMicrousdPerMillion": 1_000_000,
            "outputCostMicrousdPerMillion": 2_000_000,
            "promptCacheReadCostsByTtl": { "5m": 100_000, "1h": 200_000 },
            "promptCacheWriteCostsByTtl": { "5m": 1_250_000, "1h": 2_500_000 },
        }))
        .unwrap();

        assert_eq!(price.cached_input_micro_usd_per_million, None);
        assert_eq!(price.cache_write_5m_micro_usd_per_million, Some(1_250_000));
        assert_eq!(price.cache_write_1h_micro_usd_per_million, Some(2_500_000));
    }

    #[test]
    fn detects_openrouter_style_token_prices_without_floating_point() {
        let price = detected_model_price(&json!({
            "id": "external-model",
            "pricing": {
                "prompt": "0.0000025",
                "completion": "0.000015",
                "input_cache_read": "0.00000025",
                "input_cache_write": "0.000003125",
            }
        }));
        assert_eq!(
            price,
            Some(ApiModelPriceOverride {
                input_micro_usd_per_million: 2_500_000,
                cached_input_micro_usd_per_million: Some(250_000),
                cache_write_micro_usd_per_million: Some(3_125_000),
                cache_write_1h_micro_usd_per_million: None,
                output_micro_usd_per_million: 15_000_000,
                ..Default::default()
            })
        );
    }

    #[test]
    fn keeps_explicit_ttl_prices_outside_a_messages_route() {
        let price = detected_model_price(&json!({
            "id": "openai-compatible-model",
            "inputCostMicrousdPerMillion": 1_000_000,
            "outputCostMicrousdPerMillion": 2_000_000,
            "cacheCreationInputCostMicrousdPerMillion": 1_250_000,
            "promptCacheWriteCostsByTtl": { "5m": 1_250_000, "1h": 2_500_000 }
        }))
        .unwrap();

        assert_eq!(price.cache_write_5m_micro_usd_per_million, Some(1_250_000));
        assert_eq!(price.cache_write_1h_micro_usd_per_million, Some(2_500_000));
    }

    #[test]
    fn merges_only_compatible_responses_window_prices() {
        let quote = |rates| {
            detected_model_price(&json!({
                "inputMicroUsdPerMillion": 1, "outputMicroUsdPerMillion": 2, "pricing": rates
            }))
            .unwrap()
        };
        let short = quote(json!({"cacheWrite30mMicroUsdPerMillion":0}));
        let long = quote(json!({"promptCacheWriteCostsByTtl":{"12h":40,"48h":90}}));
        let combined = merge_route_model_price(short, long).unwrap();
        assert_eq!(combined.cache_write_30m_micro_usd_per_million, Some(0));
        assert_eq!(combined.cache_write_12h_micro_usd_per_million, Some(40));
        assert_eq!(combined.cache_write_micro_usd_per_million, None);
        let other = quote(json!({"cache_write_12h_micro_usd_per_million":42}));
        assert!(merge_route_model_price(combined, other).is_none());
    }

    #[test]
    fn detects_ttl_cache_prices_inside_pricing() {
        let price = detected_model_price(&json!({
            "id": "ttl-model",
            "pricing": {
                "prompt": "0.000001",
                "completion": "0.000002",
                "promptCacheWriteCostsByTtl": { "5m": 1_250_000, "1h": 2_500_000 }
            }
        }))
        .unwrap();
        assert_eq!(price.cache_write_5m_micro_usd_per_million, Some(1_250_000));
        assert_eq!(price.cache_write_1h_micro_usd_per_million, Some(2_500_000));
    }

    #[test]
    fn does_not_guess_a_ttl_for_generic_cache_creation() {
        let price = detected_model_price(&json!({
            "id": "generic-model",
            "inputCostMicrousdPerMillion": 1_000_000,
            "outputCostMicrousdPerMillion": 2_000_000,
            "cacheCreationInputCostMicrousdPerMillion": 1_250_000,
            "pricing": { "input_cache_write": "0.00000125" }
        }))
        .unwrap();
        assert_eq!(price.cache_write_5m_micro_usd_per_million, None);
        assert_eq!(price.cache_write_1h_micro_usd_per_million, None);
        assert_eq!(price.cache_write_micro_usd_per_million, Some(1_250_000));
    }

    #[test]
    fn ttl_read_prices_require_a_uniform_rate_not_a_preferred_window() {
        for (rates, expected) in [
            (
                json!({"5m": 100_000, "1h": 100_000, "17m": 100_000}),
                Some(100_000),
            ),
            (json!({"5m": 100_000, "1h": 200_000}), None),
            (json!({"17m": 0}), Some(0)),
            (json!({"5m": 0, "17m": null}), None),
            (json!({}), None),
        ] {
            for nested in [false, true] {
                let mut model = json!({
                    "inputMicroUsdPerMillion": 1_000_000,
                    "outputMicroUsdPerMillion": 2_000_000
                });
                if nested {
                    model["pricing"] = json!({"promptCacheReadCostsByTtl": rates});
                } else {
                    model["promptCacheReadCostsByTtl"] = rates.clone();
                }
                let price = detected_model_price(&model).unwrap();
                assert_eq!(
                    price.cached_input_micro_usd_per_million, expected,
                    "{model}"
                );
            }
        }
    }

    #[test]
    fn detects_scientific_notation_without_floating_point() {
        let price = detected_model_price(&json!({
            "id": "scientific-model",
            "pricing": {
                "prompt": 1e-6,
                "completion": 2.5e-6,
            }
        }));
        assert_eq!(
            price,
            Some(ApiModelPriceOverride {
                input_micro_usd_per_million: 1_000_000,
                cached_input_micro_usd_per_million: None,
                cache_write_5m_micro_usd_per_million: None,
                cache_write_1h_micro_usd_per_million: None,
                output_micro_usd_per_million: 2_500_000,
                ..Default::default()
            })
        );
    }

    #[test]
    fn ignores_incomplete_or_invalid_catalog_prices() {
        assert!(
            detected_model_price(&json!({
                "id": "incomplete",
                "inputCostMicrousdPerMillion": 1_000_000,
            }))
            .is_none()
        );
        assert!(
            detected_model_price(&json!({
                "id": "invalid",
                "pricing": { "prompt": "-1", "completion": "0.000001" },
            }))
            .is_none()
        );
    }

    #[test]
    fn does_not_turn_request_priced_models_into_zero_cost_token_models() {
        assert!(
            detected_model_price(&json!({
                "id": "image-model",
                "inputCostMicrousdPerMillion": 0,
                "outputCostMicrousdPerMillion": 0,
                "requestCostMicrousd": 500_000,
            }))
            .is_none()
        );
        assert!(
            detected_model_price(&json!({
                "id": "image-model-openrouter",
                "requestCostPerRequest": "0",
                "pricing": { "prompt": "0", "completion": "0", "request": "0.5" },
            }))
            .is_none()
        );
    }

    #[test]
    fn explicit_request_microusd_zero_wins_over_a_nested_positive_price() {
        let price = detected_model_price(&json!({
            "inputCostMicrousdPerMillion": 0,
            "outputCostMicrousdPerMillion": 0,
            "requestCostMicrousd": null,
            "requestCostMicroUsd": 0,
            "pricing": { "requestCostMicrousd": 500_000, "request": "0.5" },
        }))
        .unwrap();

        assert_eq!(price, ApiModelPriceOverride::default());
    }
}
