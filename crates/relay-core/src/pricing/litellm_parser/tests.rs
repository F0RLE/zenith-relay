use super::*;
use serde_json::json;

#[test]
fn responses_windows_survive_catalog_compaction_discounts_and_exact_usage() {
    use crate::pricing::{AccountSalePricing, SalePriceTier};
    use crate::usage::ApiEquivalentUsage;
    let quote = parse_entry(
        "synthetic",
        &json!({
            "litellm_provider":"openai", "input_cost_per_token":8e-6, "output_cost_per_token":40e-6,
            "cache_read_input_token_cost":4e-7, "cache_creation_input_token_cost":10e-6,
            "cache_creation_input_token_cost_above_12hr":21e-6,
            "cache_creation_input_token_cost_above_12hr_above_272k_tokens":0,
            "cache_creation_input_token_cost_above_12hr_priority":37e-6,
            "cache_creation_input_token_cost_above_48hr":45e-6
        }),
    )
    .unwrap()
    .unwrap()
    .token_price()
    .unwrap();
    assert_eq!(quote.cache_write, None);
    assert_eq!(quote.cache_write_30m, Some(10_000_000));
    assert_eq!(quote.cache_write_12h, Some(21_000_000));
    assert_eq!(quote.priority.cache_write_12h, Some(37_000_000));
    let sale = AccountSalePricing {
        discount_bps: Some(9750),
        ..Default::default()
    };
    let rates = |n| {
        sale.rates(
            &Default::default(),
            "synthetic",
            Some(quote),
            SalePriceTier::Standard,
            n,
        )
    };
    assert_eq!(rates(272_000).cache_write_12h, Some(525_000));
    assert_eq!(rates(272_001).cache_write_12h, Some(0));
    assert_eq!(rates(272_001).cache_write_30m, Some(250_000));
    for (window, cost) in [
        ("30m", Some(250)),
        ("12h", Some(525)),
        ("48h", None),
        ("30m, 12h", None),
    ] {
        let usage = ApiEquivalentUsage::from_reported_tokens(
            Some(1000),
            Some(0),
            Some(1000),
            Some(window),
            Some(0),
            None,
        );
        assert_eq!(usage.estimated_micro_usd(rates(0)), cost, "{window}");
    }
}

#[test]
fn image_token_tariff_keeps_modalities_without_a_text_output_rate() {
    let entry = parse_entry(
        "synthetic-image",
        &json!({
            "litellm_provider": "openai", "mode": "image_generation",
            "input_cost_per_token": 0.000005,
            "cache_read_input_token_cost": 0.00000125,
            "input_cost_per_image_token": 0.000008,
            "cache_read_input_image_token_cost": 0.000002,
            "output_cost_per_image_token": 0.00003,
            "output_cost_per_image_token_batches": 0.000015
        }),
    )
    .unwrap()
    .unwrap();
    assert!(entry.token_price().is_none());
    assert_eq!(
        serde_json::to_value(&entry).unwrap().get("token"),
        Some(&Value::Null)
    );
    assert_eq!(
        entry.image,
        Some(ImageModelPrice {
            input_text_micro_usd_per_million: Some(5_000_000),
            cached_text_micro_usd_per_million: Some(1_250_000),
            input_micro_usd_per_image_token: Some(8_000_000),
            cached_image_micro_usd_per_million: Some(2_000_000),
            output_micro_usd_per_image_token: Some(30_000_000),
            ..Default::default()
        })
    );
}

#[test]
fn openai_creation_tariffs_keep_their_generic_component_and_schedules() {
    let entry = parse_entry("synthetic-openai", &json!({
            "litellm_provider":"openai", "input_cost_per_token":2e-6,
            "supports_prompt_cache_breakpoint":true,
            "output_cost_per_token":10e-6, "cache_creation_input_token_cost":2.5e-6,
            "input_cost_per_token_flex":1e-6, "cache_creation_input_token_cost_flex":1.25e-6,
            "input_cost_per_token_priority":4e-6, "cache_creation_input_token_cost_priority":5e-6,
            "input_cost_per_token_ultrafast":12e-6, "cache_creation_input_token_cost_ultrafast":15e-6,
            "input_cost_per_token_above_272k_tokens":4e-6,
            "cache_creation_input_token_cost_above_272k_tokens":5e-6
        })).unwrap().unwrap().token_price().unwrap();
    assert_eq!(entry.cache_write_5m, None);
    assert_eq!(entry.cache_write_1h, None);
    assert_eq!(entry.cache_write_30m, None);
    assert_eq!(entry.cache_write, Some(2_500_000));
    assert_eq!(entry.flex.cache_write, Some(1_250_000));
    assert_eq!(entry.priority.cache_write, Some(5_000_000));
    assert_eq!(entry.ultrafast.cache_write, Some(15_000_000));
    assert_eq!(entry.above_272k.standard.cache_write, Some(5_000_000));
    assert_eq!(entry.clear_messages_cache_writes(), entry);
}

#[test]
fn generic_creation_tariffs_do_not_become_anthropic_windows_for_other_providers() {
    for provider in [
        None,
        Some("azure"),
        Some("bedrock_converse"),
        Some("vertex_ai"),
        Some("deepseek"),
        Some("minimax"),
        Some("zai"),
        Some("custom"),
    ] {
        let token = parse_entry(
            "synthetic-claude-or-gpt-name",
            &json!({
                "litellm_provider": provider,
                "input_cost_per_token": 2e-6,
                "output_cost_per_token": 10e-6,
                "cache_creation_input_token_cost": 0,
                "cache_creation_input_token_cost_priority": 3e-6,
                "cache_creation_input_token_cost_above_200k_tokens": 4e-6
            }),
        )
        .unwrap()
        .unwrap()
        .token_price()
        .unwrap();
        assert_eq!(token.cache_write, Some(0), "{provider:?}");
        assert_eq!(token.cache_write_5m, None, "{provider:?}");
        assert_eq!(token.priority.cache_write, Some(3_000_000), "{provider:?}");
        assert_eq!(token.above_200k.standard.cache_write, Some(4_000_000));
        assert_eq!(token.clear_messages_cache_writes(), token);
    }
}

#[test]
fn anthropic_source_contract_keeps_distinct_window_prices() {
    for provider in ["anthropic", " ANTHROPIC ", "vertex_ai-anthropic_models"] {
        let token = parse_entry(
            "synthetic-model",
            &json!({
                "litellm_provider": provider,
                "input_cost_per_token": 2e-6,
                "output_cost_per_token": 10e-6,
                "cache_creation_input_token_cost": 2.5e-6,
                "cache_creation_input_token_cost_above_1hr": 4e-6,
                "cache_creation_input_token_cost_above_200k_tokens_priority": 5e-6,
                "cache_creation_input_token_cost_above_1hr_above_200k_tokens_priority": 8e-6
            }),
        )
        .unwrap()
        .unwrap()
        .token_price()
        .unwrap();
        assert_eq!(token.cache_write, None);
        assert_eq!(token.cache_write_5m, Some(2_500_000));
        assert_eq!(token.cache_write_1h, Some(4_000_000));
        let long_context = token.above_200k.priority;
        assert_eq!(long_context.cache_write, None);
        assert_eq!(long_context.cache_write_5m, Some(5_000_000));
        assert_eq!(long_context.cache_write_1h, Some(8_000_000));
    }
}

#[test]
fn missing_creation_prices_and_other_provider_quotes_are_not_guessed() {
    for provider in ["openai", "anthropic", "custom"] {
        let entry = parse_entry(
            "synthetic",
            &json!({
                "litellm_provider":provider, "input_cost_per_token":2e-6,
                "output_cost_per_token":10e-6
            }),
        )
        .unwrap()
        .unwrap()
        .token_price()
        .unwrap();
        assert_eq!(entry.cache_write, None);
    }
    let entry = parse_entry(
        "synthetic",
        &json!({
            "litellm_provider":"openai", "input_cost_per_token":2e-6,
            "output_cost_per_token":10e-6, "cache_creation_input_token_cost":3e-6
        }),
    )
    .unwrap()
    .unwrap()
    .token_price()
    .unwrap();
    assert_eq!(entry.cache_write, Some(3_000_000));
}

#[test]
fn parses_cache_windows_without_substituting_input_price() {
    let pricing_entry = parse_entry(
        "claude-sonnet-4",
        &json!({
            "litellm_provider": "anthropic",
            "input_cost_per_token": 3e-6,
            "output_cost_per_token": 15e-6,
            "cache_read_input_token_cost": 0.3e-6,
            "cache_creation_input_token_cost": 3.75e-6,
            "cache_creation_input_token_cost_above_1hr": 6e-6
        }),
    )
    .unwrap()
    .unwrap();
    let token = pricing_entry.token_price().unwrap();
    assert_eq!(token.input, 3_000_000);
    assert_eq!(token.cache_read, Some(300_000));
    assert_eq!(token.cache_write_5m, Some(3_750_000));
    assert_eq!(token.cache_write_1h, Some(6_000_000));
}

#[test]
fn parses_flex_priority_and_long_context_without_filling_gaps() {
    let pricing_entry = parse_entry(
        "gpt-6.1-sol",
        &json!({
            "litellm_provider": "openai",
            "input_cost_per_token": 2e-6,
            "output_cost_per_token": 10e-6,
            "cache_read_input_token_cost": 0.1e-6,
            "cache_creation_input_token_cost": 2.5e-6,
            "input_cost_per_token_flex": 1e-6,
            "output_cost_per_token_flex": 5e-6,
            "cache_read_input_token_cost_priority": 0.2e-6,
            "input_cost_per_token_priority": 4e-6,
            "output_cost_per_token_priority": 20e-6,
            "input_cost_per_token_above_272k_tokens": 4e-6,
            "output_cost_per_token_above_272k_tokens": 15e-6,
            "input_cost_per_token_above_272k_tokens_priority": 8e-6,
            "output_cost_per_token_above_272k_tokens_priority": 30e-6,
            "input_cost_per_token_above_200k_tokens_flex": 3e-6
        }),
    )
    .unwrap()
    .unwrap();
    let token = pricing_entry.token_price().unwrap();
    assert_eq!(token.flex.input, Some(1_000_000));
    assert_eq!(token.flex.output, Some(5_000_000));
    assert_eq!(token.flex.cache_read, None);
    assert_eq!(token.priority.input, Some(4_000_000));
    assert_eq!(token.priority.output, Some(20_000_000));
    assert_eq!(token.priority.cache_read, Some(200_000));
    assert_eq!(token.priority.cache_write_5m, None);
    assert!(token.above_200k.standard.is_empty());
    assert_eq!(token.above_200k.flex.input, Some(3_000_000));
    assert_eq!(token.above_200k.flex.output, None);
    assert_eq!(token.above_272k.standard.input, Some(4_000_000));
    assert_eq!(token.above_272k.standard.output, Some(15_000_000));
    assert_eq!(token.above_272k.priority.input, Some(8_000_000));
    assert_eq!(token.above_272k.priority.output, Some(30_000_000));
    assert!(token.above_272k.flex.is_empty());
}

#[test]
fn parses_each_published_context_threshold_and_cache_schedule() {
    for threshold in ["100k", "128k", "200k", "272k", "512k"] {
        let mut record = json!({
            "input_cost_per_token": 1e-6,
            "output_cost_per_token": 2e-6,
            "max_input_tokens": 1_000_000
        });
        for suffix in ["", "_flex", "_priority", "_ultrafast"] {
            record[format!("input_cost_per_token_above_{threshold}_tokens{suffix}")] = json!(3e-6);
            record[format!("cache_read_input_token_cost_above_{threshold}_tokens{suffix}")] =
                json!(0);
            record[format!(
                "cache_creation_input_token_cost_above_1hr_above_{threshold}_tokens{suffix}"
            )] = json!(5e-6);
        }
        let token = parse_entry("synthetic-model", &record)
            .unwrap()
            .unwrap()
            .token_price()
            .unwrap();
        let published: Vec<_> = token
            .context_rates()
            .into_iter()
            .filter(|(_, rates)| !rates.is_empty())
            .collect();
        assert_eq!(published.len(), 1);
        assert_eq!(format!("{}k", published[0].0 / 1000), threshold);
        for rates in [
            published[0].1.standard,
            published[0].1.flex,
            published[0].1.priority,
            published[0].1.ultrafast,
        ] {
            assert_eq!(rates.input, Some(3_000_000));
            assert_eq!(rates.output, None);
            assert_eq!(rates.cache_read, Some(0));
            assert_eq!(rates.cache_write_1h, Some(5_000_000));
        }
        let cleared = token.clear_messages_cache_writes();
        for (_, rates) in cleared.context_rates() {
            for rate in [rates.standard, rates.flex, rates.priority, rates.ultrafast] {
                assert_eq!(rate.cache_write_5m, None);
                assert_eq!(rate.cache_write_1h, None);
            }
        }
    }
}

#[test]
fn keeps_image_and_request_prices_out_of_token_price() {
    let image_pricing_entry = parse_entry(
        "gemini-image",
        &json!({
            "litellm_provider": "gemini",
            "mode": "image_generation",
            "output_cost_per_image": 0.039
        }),
    )
    .unwrap()
    .unwrap();
    assert!(image_pricing_entry.token_price().is_none());
    assert_eq!(
        image_pricing_entry
            .image
            .unwrap()
            .output_micro_usd_per_image,
        Some(39_000)
    );

    let request_pricing_entry =
        parse_entry("custom-request", &json!({"input_cost_per_request": 0.005}))
            .unwrap()
            .unwrap();
    assert!(request_pricing_entry.token_price().is_none());
    assert_eq!(request_pricing_entry.request_micro_usd, Some(5_000));
    for price in [
        json!({ "input_cost_per_token": 0, "output_cost_per_token": 0, "cost_per_request": 0.005 }),
        json!({ "input_cost_per_token": 0, "output_cost_per_token": 0, "output_cost_per_image": 0.04 }),
    ] {
        assert!(
            parse_entry("request-or-image", &price)
                .unwrap()
                .unwrap()
                .token_price()
                .is_none()
        );
    }
    let free = parse_entry(
        "free-token-model",
        &json!({
            "input_cost_per_token": 0, "output_cost_per_token": 0
        }),
    )
    .unwrap()
    .unwrap();
    assert_eq!(free.token_price().unwrap().input, 0);
}

#[test]
fn token_image_and_request_rates_share_the_limit_after_conversion() {
    for (key, limit, above) in [
        ("input_cost_per_token", "1", "1.000000000001"),
        ("output_cost_per_image", "1000000", "1000000.000001"),
        ("cost_per_request", "1000000", "1000000.000001"),
    ] {
        let mut record = json!({"output_cost_per_token": 0});
        record[key] = json!(limit);
        assert!(parse_entry("synthetic", &record).unwrap().is_some());
        record[key] = json!(above);
        assert!(matches!(
            parse_entry("synthetic", &record),
            Err(PricingError::Overflow)
        ));
    }
}

#[test]
fn request_prices_keep_first_present_alias() {
    let mut record = json!({"input_cost_per_request": null, "cost_per_request": 0.005});
    assert!(parse_entry("synthetic", &record).unwrap().is_none());
    record["input_cost_per_request"] = json!(0);
    assert!(matches!(
        parse_entry("synthetic", &record),
        Err(PricingError::InvalidAmount)
    ));
    record["input_cost_per_request"] = json!(0.002);
    let entry = parse_entry("synthetic", &record).unwrap().unwrap();
    assert_eq!(entry.request_micro_usd, Some(2_000));
}
