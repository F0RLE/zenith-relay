use super::estimate::estimate_api_equivalent_breakdown_with_token_price;
use super::*;
use crate::pricing::{
    MAX_MODEL_PRICE_MICRO_USD_PER_MILLION, PriceSource, PricingCatalog, PricingContext, TokenPrice,
};
use std::collections::BTreeMap;

fn fixture_catalog() -> PricingCatalog {
    PricingCatalog::from_litellm_json(include_str!("../../../tests/fixtures/litellm-prices.json"))
        .expect("pricing fixture must be valid")
}

fn estimate_api_equivalent_with_token_price(
    usage: ApiEquivalentUsage,
    quote: Option<TokenPrice>,
) -> ApiEquivalentSummary {
    estimate_api_equivalent_breakdown_with_token_price(usage, quote).0
}

#[test]
fn image_token_aggregates_never_borrow_a_text_rate() {
    let catalog = PricingCatalog::from_litellm_json(
        r#"{
        "gpt-image-synthetic": {"litellm_provider":"openai",
            "input_cost_per_token":0.000005,"output_cost_per_token":0.00003}
    }"#,
    )
    .unwrap();
    let context = PricingContext::default();
    let usage =
        ApiEquivalentUsage::from_reported_tokens(Some(10), None, None, None, Some(5), Some(15));
    let resolver = CatalogPriceResolver::new(&catalog, &context);
    for kind in ["account", "source"] {
        let (result, source) =
            resolver.estimate_with_source(kind, "synthetic", Some("gpt-image-synthetic"), usage);
        assert_eq!(result.priced_tokens, 0);
        assert_eq!(result.unpriced_tokens, 15);
        assert_eq!(source, PriceSource::Unpriced);
    }
}

#[test]
fn explicit_unknown_service_tiers_never_borrow_standard_or_other_schedule_prices() {
    let quote = crate::pricing::TokenPrice {
        input: 1_000_000,
        output: 2_000_000,
        cache_read: Some(0),
        cache_write: Some(0),
        ..Default::default()
    };
    let usage = ApiEquivalentUsage::from_reported_tokens(
        Some(100),
        Some(30),
        Some(20),
        None,
        Some(10),
        Some(110),
    );
    for tier in ["premium_v2", "batch", "scale", "auto", "unknown"] {
        let measured = usage.with_observed_rates(Some(tier), Some(100));
        assert_eq!(measured.price_class, UsagePriceClass::Unknown, "{tier}");
        let (value, parts) =
            estimate_api_equivalent_breakdown_with_token_price(measured, Some(quote));
        assert_eq!(
            value,
            ApiEquivalentSummary {
                micro_usd: 0,
                priced_tokens: 0,
                unpriced_tokens: 110
            },
            "{tier}"
        );
        assert_eq!(parts.cache_read.unwrap().unpriced_tokens, 30);
        assert_eq!(parts.cache_write.unwrap().unpriced_tokens, 20);
        assert_eq!(
            UsagePriceClass::from_label(measured.price_class.as_label()),
            UsagePriceClass::Unknown
        );
        assert_eq!(UsagePriceClass::observed_label(Some(tier)), tier);
    }
    for tier in [None, Some(""), Some("default"), Some(" Standard ")] {
        assert_eq!(
            UsagePriceClass::from_observed(tier),
            UsagePriceClass::Standard
        );
    }
}

#[test]
fn stored_price_labels_do_not_apply_observed_aliases_or_trim() {
    assert_eq!(UsagePriceClass::from_label(""), UsagePriceClass::Standard);
    for label in ["fast", "default", "FLEX", " standard ", "\tpriority"] {
        assert_eq!(UsagePriceClass::from_label(label), UsagePriceClass::Unknown);
    }
    assert_eq!(
        UsagePriceClass::observed_label(Some("\u{a0}FAST\t")),
        "priority"
    );
}

fn fixture_account_estimate(model: &str, usage: ApiEquivalentUsage) -> ApiEquivalentSummary {
    CatalogPriceResolver::new(&fixture_catalog(), &PricingContext::default()).estimate(
        "account",
        "fixture-account",
        Some(model),
        usage,
    )
}

#[test]
fn generic_creation_rate_does_not_require_or_invent_a_retention_window() {
    let quote = crate::pricing::TokenPrice {
        input: 2_000_000,
        cache_read: Some(100_000),
        cache_write: Some(2_500_000),
        output: 10_000_000,
        ..Default::default()
    };
    for ttl in [None, Some("17m"), Some("36h"), Some("5m"), Some("1h")] {
        let usage = ApiEquivalentUsage::from_reported_tokens(
            Some(75_550),
            Some(64_048),
            Some(10_437),
            ttl,
            Some(1_234),
            Some(76_784),
        );
        let (total, parts) = estimate_api_equivalent_breakdown_with_token_price(usage, Some(quote));
        assert_eq!(parts.cache_write.unwrap().micro_usd, 26_093, "{ttl:?}");
        assert_eq!(total.micro_usd, 46_968, "{ttl:?}");
        assert_eq!(total.unpriced_tokens, 0, "{ttl:?}");
    }
    let unknown = ApiEquivalentUsage::from_reported_tokens(
        Some(75_550),
        Some(64_048),
        Some(10_437),
        None,
        Some(1_234),
        Some(76_784),
    );
    let ambiguous = crate::pricing::TokenPrice {
        cache_write_1h: Some(9_000_000),
        ..quote
    };
    assert_eq!(
        estimate_api_equivalent_with_token_price(unknown, Some(ambiguous)).unpriced_tokens,
        10_437
    );
}

#[test]
fn itemized_estimates_preserve_component_rounding_and_unknown_prices() {
    let quote = crate::pricing::TokenPrice {
        input: 1_500_000,
        cache_read: Some(500_000),
        cache_write_5m: Some(2_500_000),
        output: 4_500_000,
        ..Default::default()
    };
    let usage = ApiEquivalentUsage::from_reported_tokens(
        Some(4),
        Some(1),
        Some(2),
        Some("5m"),
        Some(1),
        Some(5),
    );
    let (total, parts) = estimate_api_equivalent_breakdown_with_token_price(usage, Some(quote));
    assert_eq!(
        total,
        ApiEquivalentSummary {
            micro_usd: 13,
            priced_tokens: 5,
            unpriced_tokens: 0
        }
    );
    assert_eq!(parts.uncached_input.unwrap().micro_usd, 2);
    assert_eq!(parts.cache_read.unwrap().micro_usd, 1);
    assert_eq!(parts.cache_write.unwrap().micro_usd, 5);
    assert_eq!(parts.input.unwrap().micro_usd, 8);
    assert_eq!(parts.output.unwrap().micro_usd, 5);

    let unknown_ttl =
        ApiEquivalentUsage::from_reported_tokens(Some(4), Some(1), Some(2), None, Some(1), Some(5));
    let (total, parts) =
        estimate_api_equivalent_breakdown_with_token_price(unknown_ttl, Some(quote));
    assert_eq!(
        total,
        ApiEquivalentSummary {
            micro_usd: 8,
            priced_tokens: 3,
            unpriced_tokens: 2
        }
    );
    assert_eq!(parts.cache_write.unwrap().unpriced_tokens, 2);
    assert_eq!(parts.input.unwrap().unpriced_tokens, 2);

    let (total, parts) = estimate_api_equivalent_breakdown_with_token_price(usage, None);
    assert_eq!(total.unpriced_tokens, 5);
    assert_eq!(parts.input.unwrap().unpriced_tokens, 4);
    assert_eq!(parts.output.unwrap().unpriced_tokens, 1);

    let (total, parts) = estimate_api_equivalent_breakdown_with_token_price(
        ApiEquivalentUsage {
            cached_input_tokens: Some(0),
            total_tokens: Some(20),
            ..Default::default()
        },
        Some(quote),
    );
    assert_eq!(total.unpriced_tokens, 20);
    assert_eq!(parts.cache_read, Some(ApiEquivalentSummary::default()));
    assert_eq!(parts.uncached_input, None);
    assert_eq!(parts.output, None);
}

#[test]
fn observed_sums_keep_rollup_buckets_and_gate_complete_aggregates() {
    let complete = ApiEquivalentUsage::from_observed_sums(ObservedUsageSums {
        input_tokens: Some(10),
        cached_input_tokens: Some(4),
        cache_write_5m_tokens: Some(2),
        cache_write_1h_tokens: None,
        cache_write_30m_tokens: None,
        cache_write_12h_tokens: Some(3),
        unknown_cache_write_tokens: Some(1),
        output_tokens: Some(3),
        total_tokens: Some(13),
        input_samples: 2,
        cached_samples: 2,
        cache_write_samples: 1,
        output_samples: 1,
        total_samples: 1,
        gate_measured_buckets: true,
    });
    assert_eq!(complete.cached_input_tokens, Some(4));
    assert_eq!(complete.cache_write_1h_tokens, Some(0));
    assert_eq!(complete.output_tokens, Some(3));
    assert_eq!(complete.total_tokens, Some(13));

    let partial = ApiEquivalentUsage::from_observed_sums(ObservedUsageSums {
        input_tokens: Some(10),
        cached_input_tokens: Some(4),
        cache_write_5m_tokens: Some(2),
        unknown_cache_write_tokens: Some(1),
        output_tokens: Some(3),
        total_tokens: Some(13),
        input_samples: 2,
        cached_samples: 1,
        gate_measured_buckets: true,
        ..ObservedUsageSums::default()
    });
    assert_eq!(partial.input_tokens, Some(10));
    assert_eq!(partial.cached_input_tokens, None);
    assert_eq!(partial.cache_write_5m_tokens, None);
    assert_eq!(partial.output_tokens, None);
    assert_eq!(partial.total_tokens, None);

    let rollup = ApiEquivalentUsage::from_observed_sums(ObservedUsageSums {
        input_tokens: Some(10),
        cached_input_tokens: Some(4),
        cache_write_5m_tokens: Some(2),
        unknown_cache_write_tokens: Some(1),
        output_tokens: Some(3),
        total_tokens: Some(13),
        ..ObservedUsageSums::default()
    });
    assert_eq!(rollup.input_tokens, Some(10));
    assert_eq!(rollup.cached_input_tokens, None);
    assert_eq!(rollup.output_tokens, Some(3));
    assert_eq!(rollup.total_tokens, Some(13));
}

#[test]
fn image_prices_come_from_the_litellm_fixture_without_invented_dimensions() {
    let catalog = fixture_catalog();
    let prices = catalog.image_request_prices("GPT-IMAGE-2");
    assert_eq!(prices.len(), 2);
    assert_eq!(prices[0].operation, "generation");
    assert_eq!(prices[0].quality, "default");
    assert_eq!(prices[0].size, "default");
    assert_eq!(prices[0].micro_usd, 6_000);
    assert_eq!(prices[1].operation, "edit");
    assert!(catalog.image_request_prices("gpt-5.6").is_empty());
}

#[test]
fn litellm_catalog_prices_known_models_without_floating_point() {
    let catalog = fixture_catalog();
    let usage = ApiEquivalentUsage {
        input_tokens: Some(1_000_000),
        cached_input_tokens: Some(400_000),
        output_tokens: Some(100_000),
        total_tokens: Some(1_100_000),
        ..Default::default()
    };
    let estimate = fixture_account_estimate("gpt-5.4", usage);
    assert_eq!(estimate.micro_usd, 3_100_000);
    assert_eq!(estimate.priced_tokens, 1_100_000);
    assert_eq!(estimate.unpriced_tokens, 0);
    assert_eq!(
        catalog
            .resolve_account("GPT-5.4", Some("openai"))
            .quote
            .unwrap()
            .cache_read,
        Some(250_000)
    );
    assert_eq!(
        catalog
            .resolve_account("gpt-5.4-mini", Some("openai"))
            .quote
            .unwrap()
            .cache_read,
        Some(75_000)
    );
}

#[test]
fn gpt_56_official_catalog_prices_match_current_rates() {
    let expected = [
        ("gpt-5.6-sol", 4_000_000, 400_000, 5_000_000, 20_000_000),
        ("gpt-5.6-terra", 2_000_000, 200_000, 2_500_000, 12_000_000),
        ("gpt-5.6-luna", 200_000, 20_000, 250_000, 1_200_000),
    ];

    let catalog = fixture_catalog();
    for (model, input, cached_input, cache_write, output) in expected {
        let price = catalog
            .resolve_account(model, Some("openai"))
            .quote
            .expect("GPT-5.6 model is in the fixture catalog");
        assert_eq!(price.input, input, "{model}");
        assert_eq!(price.cache_read, Some(cached_input), "{model} cached input");
        assert_eq!(price.cache_write, Some(cache_write), "{model} cache write");
        assert_eq!(price.output, output, "{model}");
    }

    let legacy = catalog
        .resolve_account("gpt-5.5", Some("openai"))
        .quote
        .expect("GPT-5.5 is in the fixture catalog");
    assert_eq!(legacy.input, 5_000_000);
    assert_eq!(legacy.cache_read, Some(500_000));
    assert_eq!(legacy.cache_write_5m, None);
    assert_eq!(legacy.output, 30_000_000);
}

#[test]
fn unknown_or_unsplit_usage_is_never_silently_priced() {
    assert_eq!(
        fixture_account_estimate(
            "private-model",
            ApiEquivalentUsage {
                input_tokens: Some(2),
                cached_input_tokens: Some(1),
                output_tokens: Some(3),
                total_tokens: Some(5),
                ..Default::default()
            },
        ),
        ApiEquivalentSummary {
            micro_usd: 0,
            priced_tokens: 0,
            unpriced_tokens: 5
        }
    );
    assert_eq!(
        fixture_account_estimate(
            "gpt-5.4",
            ApiEquivalentUsage {
                total_tokens: Some(9),
                ..Default::default()
            },
        ),
        ApiEquivalentSummary {
            micro_usd: 0,
            priced_tokens: 0,
            unpriced_tokens: 9
        }
    );
    assert_eq!(
        fixture_account_estimate(
            "gpt-5.4",
            ApiEquivalentUsage {
                input_tokens: Some(10),
                cached_input_tokens: Some(100),
                output_tokens: Some(0),
                total_tokens: Some(10),
                ..Default::default()
            },
        )
        .micro_usd,
        3
    );
    assert_eq!(
        fixture_account_estimate(
            "gpt-5.6-sol",
            ApiEquivalentUsage {
                input_tokens: Some(1_000_000),
                cached_input_tokens: Some(100_000),
                cache_write_5m_tokens: Some(200_000),
                output_tokens: Some(0),
                total_tokens: Some(1_000_000),
                ..Default::default()
            },
        )
        .micro_usd,
        3_840_000
    );
    assert_eq!(
        fixture_account_estimate(
            "gpt-5.6-sol",
            ApiEquivalentUsage {
                input_tokens: Some(100),
                unknown_cache_write_tokens: Some(20),
                output_tokens: Some(0),
                total_tokens: Some(100),
                ..Default::default()
            },
        ),
        ApiEquivalentSummary {
            micro_usd: 420,
            priced_tokens: 100,
            unpriced_tokens: 0,
        }
    );
    assert_eq!(
        fixture_account_estimate(
            "gpt-5.6-sol",
            ApiEquivalentUsage {
                input_tokens: Some(100),
                cache_write_5m_tokens: Some(20),
                output_tokens: Some(0),
                total_tokens: Some(100),
                ..Default::default()
            },
        ),
        ApiEquivalentSummary {
            micro_usd: 420,
            priced_tokens: 100,
            unpriced_tokens: 0,
        }
    );
    assert_eq!(
        fixture_catalog()
            .resolve_account("gpt-future-codex", Some("openai"))
            .source,
        PriceSource::Unpriced
    );
}

#[test]
fn explicit_price_values_both_cache_write_windows() {
    let custom = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_500_000,
        cached_input_micro_usd_per_million: Some(150_000),
        cache_write_5m_micro_usd_per_million: Some(1_875_000),
        cache_write_1h_micro_usd_per_million: Some(3_000_000),
        output_micro_usd_per_million: 2_500_000,
        ..Default::default()
    };
    assert_eq!(
        estimate_api_equivalent_with_token_price(
            ApiEquivalentUsage {
                input_tokens: Some(1_000_000),
                cached_input_tokens: Some(400_000),
                cache_write_5m_tokens: Some(100_000),
                cache_write_1h_tokens: Some(100_000),
                output_tokens: Some(100_000),
                total_tokens: Some(1_100_000),
                ..Default::default()
            },
            Some(custom.into()),
        ),
        ApiEquivalentSummary {
            micro_usd: 1_397_500,
            priced_tokens: 1_100_000,
            unpriced_tokens: 0,
        }
    );
}

#[test]
fn anthropic_cache_write_is_priced_once_after_input_components_are_split() {
    let price = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_000_000,
        cached_input_micro_usd_per_million: Some(100_000),
        cache_write_5m_micro_usd_per_million: Some(2_000_000),
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: 3_000_000,
        ..Default::default()
    };

    // Anthropic reports 100 uncached + 40 cache-read + 20 cache-write
    // tokens as input_tokens=160. Each component must be charged exactly
    // once rather than charging the aggregate input at the base rate too.
    assert_eq!(
        estimate_api_equivalent_with_token_price(
            ApiEquivalentUsage {
                input_tokens: Some(160),
                cached_input_tokens: Some(40),
                cache_write_5m_tokens: Some(20),
                output_tokens: Some(10),
                total_tokens: Some(170),
                ..Default::default()
            },
            Some(price.into()),
        ),
        ApiEquivalentSummary {
            micro_usd: 174,
            priced_tokens: 170,
            unpriced_tokens: 0,
        }
    );
}

#[test]
fn source_price_provenance_is_provider_then_exact_then_canonical_then_manual() {
    let provider = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_000_000,
        cached_input_micro_usd_per_million: Some(100_000),
        output_micro_usd_per_million: 2_000_000,
        ..Default::default()
    };
    let manual = ApiModelPriceOverride {
        input_micro_usd_per_million: 9_000_000,
        cached_input_micro_usd_per_million: Some(900_000),
        output_micro_usd_per_million: 9_000_000,
        ..Default::default()
    };
    let mut context = PricingContext::default();
    context.insert_source_model_prices(
        "observed".into(),
        &BTreeMap::from([("gpt-5.4".into(), provider)]),
        &BTreeMap::from([("gpt-5.4".into(), manual)]),
    );
    context.insert_source_model_prices(
        "manual".into(),
        &BTreeMap::new(),
        &BTreeMap::from([
            ("gpt-5.4".into(), manual),
            ("openai/gpt-5.4".into(), manual),
            ("private-model".into(), manual),
        ]),
    );
    let catalog = fixture_catalog();
    let resolver = CatalogPriceResolver::new(&catalog, &context);
    let usage = ApiEquivalentUsage {
        input_tokens: Some(1_000_000),
        cached_input_tokens: Some(0),
        output_tokens: Some(1_000_000),
        total_tokens: Some(2_000_000),
        ..Default::default()
    };
    for (id, model, source, micro_usd) in [
        ("observed", "gpt-5.4", PriceSource::Provider, 3_000_000),
        ("manual", "gpt-5.4", PriceSource::LiteLlmExact, 17_500_000),
        (
            "manual",
            "openai/gpt-5.4",
            PriceSource::LiteLlmCanonical,
            17_500_000,
        ),
        ("manual", "private-model", PriceSource::Manual, 18_000_000),
    ] {
        let (estimate, actual_source) =
            resolver.estimate_with_source("source", id, Some(model), usage);
        assert_eq!(actual_source, source, "{id}: {model}");
        assert_eq!(estimate.micro_usd, micro_usd, "{id}: {model}");
    }
}

#[test]
fn cache_write_estimates_require_confirmed_windows_and_preserve_zero_rates() {
    let price = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_000_000,
        output_micro_usd_per_million: 3_000_000,
        cache_write_5m_micro_usd_per_million: Some(0),
        cache_write_1h_micro_usd_per_million: Some(2_500_000),
        ..Default::default()
    };
    let model = "claude-test";
    let mut context =
        PricingContext::from_global_manual_prices(&BTreeMap::from([(model.into(), price)]));
    context.source_metadata.insert(
        "messages-source".into(),
        crate::pricing::SourcePricingMetadata {
            cache_write_models: [model.into()].into(),
            ..Default::default()
        },
    );
    let catalog = PricingCatalog::empty();
    let resolver = CatalogPriceResolver::new(&catalog, &context);
    let usage = ApiEquivalentUsage {
        input_tokens: Some(100),
        cache_write_5m_tokens: Some(20),
        cache_write_1h_tokens: Some(30),
        output_tokens: Some(10),
        ..Default::default()
    };
    for (id, write_price, priced_writes) in [("messages-source", 75, 50), ("other-source", 0, 0)] {
        let (total, breakdown) = resolver.estimate_breakdown("source", id, Some(model), usage);
        assert_eq!(
            breakdown.cache_write,
            Some(ApiEquivalentSummary {
                micro_usd: write_price,
                priced_tokens: priced_writes,
                unpriced_tokens: 50 - priced_writes,
            }),
            "{id}"
        );
        assert_eq!(total.micro_usd, 80 + write_price, "{id}");
        assert_eq!(
            resolver.estimate_with_source("source", id, Some(model), usage),
            (total, PriceSource::Manual),
            "{id}"
        );
    }
}

#[test]
fn candidate_pricing_keeps_account_and_source_rules_separate() {
    let provider = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_000_000,
        cached_input_micro_usd_per_million: Some(100_000),
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: 2_000_000,
        ..Default::default()
    };
    let manual = ApiModelPriceOverride {
        input_micro_usd_per_million: 9_000_000,
        cached_input_micro_usd_per_million: Some(900_000),
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: 9_000_000,
        ..Default::default()
    };
    let catalog = fixture_catalog();
    let context = PricingContext {
        source_evidence: BTreeMap::from([(
            "source-1".to_string(),
            BTreeMap::from([(
                "private-model".to_string(),
                crate::pricing::PriceEvidence {
                    provider: Some(provider.into()),
                    manual: None,
                },
            )]),
        )]),
        global_manual_prices: BTreeMap::from([("private-model".to_string(), manual.into())]),
        ..Default::default()
    };
    let usage = ApiEquivalentUsage {
        input_tokens: Some(1_000_000),
        cached_input_tokens: Some(0),
        output_tokens: Some(1_000_000),
        total_tokens: Some(2_000_000),
        ..Default::default()
    };

    let source_price =
        context.candidate_price(&catalog, "source", "source-1", Some("PRIVATE-MODEL"));
    assert_eq!(source_price.source, PriceSource::Provider);
    assert_eq!(source_price.quote, Some(provider.into()));
    let protocol_source_price = context.candidate_price(
        &catalog,
        "source",
        "source-1::messages",
        Some("private-model"),
    );
    assert_eq!(protocol_source_price.source, PriceSource::Provider);
    assert_eq!(protocol_source_price.quote, Some(provider.into()));
    let bridged_source_price = context.candidate_price(
        &catalog,
        "source",
        "source-1::responses_to_messages",
        Some("private-model"),
    );
    assert_eq!(bridged_source_price.source, PriceSource::Provider);
    let fallback_price =
        context.candidate_price(&catalog, "source", "missing-source", Some("private-model"));
    assert_eq!(fallback_price.source, PriceSource::Manual);
    assert_eq!(fallback_price.quote, Some(manual.into()));
    let account_price =
        context.candidate_price(&catalog, "account", "account-1", Some("private-model"));
    assert_eq!(account_price.source, PriceSource::Unpriced);

    let resolver = CatalogPriceResolver::new(&catalog, &context);
    let source_estimate = resolver.estimate("source", "source-1", Some("private-model"), usage);
    assert_eq!(
        source_estimate,
        ApiEquivalentSummary {
            micro_usd: 3_000_000,
            priced_tokens: 2_000_000,
            unpriced_tokens: 0,
        }
    );
    let account_estimate = resolver.estimate("account", "account-1", Some("private-model"), usage);
    assert_eq!(
        account_estimate,
        ApiEquivalentSummary {
            micro_usd: 0,
            priced_tokens: 0,
            unpriced_tokens: 2_000_000,
        }
    );
}

#[test]
fn price_override_input_is_normalized_and_validated_once() {
    let price = ApiModelPriceOverride::from_optional_fields(
        Some(1_400_000),
        None,
        Some(2_100_000),
        Some(4_200_000),
        Some(7_000_000),
    )
    .unwrap()
    .unwrap();
    assert_eq!(price.cached_input_micro_usd_per_million, None);
    assert!(
        ApiModelPriceOverride::from_optional_fields(
            Some(MAX_MODEL_PRICE_MICRO_USD_PER_MILLION + 1),
            None,
            None,
            None,
            Some(1),
        )
        .is_err()
    );

    let normalized =
        normalize_model_price_overrides(BTreeMap::from([(" Claude-Opus-4-8 ".to_string(), price)]))
            .unwrap();
    assert_eq!(normalized.get("claude-opus-4-8"), Some(&price));
}

#[test]
fn price_override_keys_keep_last_sorted_entry_on_collision() {
    let last = ApiModelPriceOverride {
        input_micro_usd_per_million: 2,
        ..Default::default()
    };
    let prices = BTreeMap::from([
        (" MODEL ".into(), ApiModelPriceOverride::default()),
        ("model".into(), last),
    ]);

    assert_eq!(validate_model_price_overrides(&prices), Ok(()));
    assert_eq!(
        normalize_model_price_overrides(prices).unwrap(),
        BTreeMap::from([("model".into(), last)])
    );
}

#[test]
fn price_override_validation_does_not_discard_shadowed_invalid_prices() {
    let invalid = ApiModelPriceOverride {
        input_micro_usd_per_million: MAX_MODEL_PRICE_MICRO_USD_PER_MILLION + 1,
        ..Default::default()
    };
    let free = ApiModelPriceOverride::default();
    let prices = BTreeMap::from([(" MODEL ".into(), invalid), ("model".into(), free)]);

    assert!(validate_model_price_overrides(&prices).is_err());
    assert!(normalize_model_price_overrides(prices.clone()).is_err());
    assert_eq!(
        normalize_model_price_keys(prices),
        BTreeMap::from([("model".into(), free)])
    );
    assert!(validate_model_price_overrides(&BTreeMap::from([(" ".into(), free)])).is_err());
}

#[test]
fn flex_priority_and_long_context_use_published_components_only() {
    use crate::pricing::{LongContextRates, TokenPrice, TokenRateSet};

    let quote = TokenPrice {
        input: 2_000_000,
        cache_read: Some(100_000),
        cache_write_5m: Some(2_500_000),
        cache_write_1h: None,
        output: 10_000_000,
        flex: TokenRateSet {
            input: Some(1_000_000),
            output: Some(5_000_000),
            ..TokenRateSet::EMPTY
        },
        priority: TokenRateSet {
            input: Some(4_000_000),
            output: Some(20_000_000),
            ..TokenRateSet::EMPTY
        },
        above_200k: LongContextRates::default(),
        above_272k: LongContextRates {
            standard: TokenRateSet {
                input: Some(4_000_000),
                output: Some(15_000_000),
                ..TokenRateSet::EMPTY
            },
            priority: TokenRateSet {
                input: Some(8_000_000),
                output: Some(30_000_000),
                ..TokenRateSet::EMPTY
            },
            ..LongContextRates::default()
        },
        ..Default::default()
    };
    let usage = |tier: Option<&str>, input: u64| {
        ApiEquivalentUsage {
            input_tokens: Some(input),
            cached_input_tokens: Some(0),
            output_tokens: Some(10),
            total_tokens: Some(input + 10),
            ..Default::default()
        }
        .with_observed_rates(tier, Some(input))
    };

    assert_eq!(
        estimate_api_equivalent_with_token_price(usage(None, 100), Some(quote)).micro_usd,
        token_cost_fixture(100, 2_000_000) + token_cost_fixture(10, 10_000_000)
    );
    assert_eq!(
        estimate_api_equivalent_with_token_price(usage(Some("flex"), 100), Some(quote)).micro_usd,
        token_cost_fixture(100, 1_000_000) + token_cost_fixture(10, 5_000_000)
    );
    let priority = estimate_api_equivalent_with_token_price(usage(Some("fast"), 100), Some(quote));
    assert_eq!(
        priority.micro_usd,
        token_cost_fixture(100, 4_000_000) + token_cost_fixture(10, 20_000_000)
    );
    assert_eq!(priority.unpriced_tokens, 0);

    let missing_cache = estimate_api_equivalent_with_token_price(
        ApiEquivalentUsage {
            input_tokens: Some(100),
            cached_input_tokens: Some(40),
            output_tokens: Some(10),
            total_tokens: Some(110),
            ..Default::default()
        }
        .with_observed_rates(Some("priority"), Some(100)),
        Some(quote),
    );
    assert_eq!(missing_cache.priced_tokens, 70);
    assert_eq!(missing_cache.unpriced_tokens, 40);

    let long =
        estimate_api_equivalent_with_token_price(usage(Some("priority"), 300_000), Some(quote));
    assert_eq!(
        long.micro_usd,
        token_cost_fixture(300_000, 8_000_000) + token_cost_fixture(10, 30_000_000)
    );
    let below_272k = estimate_api_equivalent_with_token_price(usage(None, 250_000), Some(quote));
    assert_eq!(
        below_272k.micro_usd,
        token_cost_fixture(250_000, 2_000_000) + token_cost_fixture(10, 10_000_000)
    );
    let ultrafast =
        estimate_api_equivalent_with_token_price(usage(Some("ultrafast"), 100), Some(quote));
    assert_eq!(
        (
            ultrafast.micro_usd,
            ultrafast.priced_tokens,
            ultrafast.unpriced_tokens
        ),
        (0, 0, 110),
    );
}

fn token_cost_fixture(tokens: u64, micro_usd_per_million: u64) -> u64 {
    let numerator = u128::from(tokens) * u128::from(micro_usd_per_million) + 500_000;
    u64::try_from(numerator / 1_000_000).unwrap()
}

#[test]
fn every_context_boundary_roundtrips_and_uses_the_highest_published_schedule() {
    use crate::pricing::TokenPrice;
    use crate::usage::UsageContextBand;
    let mut raw = serde_json::json!({
        "inputMicroUsdPerMillion": 1_000_000,
        "outputMicroUsdPerMillion": 2_000_000
    });
    for threshold in [100, 128, 200, 272, 512] {
        raw[format!("above{threshold}k")] = serde_json::json!({
            "standard": { "input": threshold * 1_000_000_u64 },
            "flex": { "input": 0 }
        });
    }
    let manual: ApiModelPriceOverride = serde_json::from_value(raw.clone()).unwrap();
    let quote = TokenPrice::from(manual);
    assert!(manual.is_valid());
    assert_eq!(ApiModelPriceOverride::from(quote), manual);
    assert_eq!(serde_json::to_value(manual).unwrap(), raw);
    let estimate = |tokens, tier| {
        estimate_api_equivalent_with_token_price(
            ApiEquivalentUsage {
                input_tokens: Some(tokens),
                output_tokens: Some(10),
                ..Default::default()
            }
            .with_observed_rates(tier, Some(tokens)),
            Some(quote),
        )
    };
    let mut previous_rate = 1_000_000;
    for threshold in [100, 128, 200, 272, 512] {
        let boundary = threshold * 1000;
        assert_eq!(
            estimate(boundary, None).micro_usd,
            token_cost_fixture(boundary, previous_rate) + 20
        );
        let rate = threshold * 1_000_000;
        assert_eq!(
            estimate(boundary + 1, None).micro_usd,
            token_cost_fixture(boundary + 1, rate) + 20
        );
        let band = UsageContextBand::from_input_tokens(Some(boundary + 1));
        assert_eq!(UsageContextBand::from_label(band.as_label()), band);
        let flex = estimate(boundary + 1, Some("flex"));
        assert_eq!(flex.micro_usd, 0);
        assert_eq!(flex.priced_tokens, boundary + 1);
        assert_eq!(flex.unpriced_tokens, 10);
        previous_rate = rate;
    }
    // A model that publishes only 128k keeps that schedule above every higher band.
    let sparse: TokenPrice = serde_json::from_value(serde_json::json!({
        "input": 1_000_000, "output": 2_000_000,
        "above128k": { "standard": { "input": 3_000_000 } }
    }))
    .unwrap();
    let usage = ApiEquivalentUsage {
        input_tokens: Some(600_000),
        ..Default::default()
    }
    .with_observed_rates(None, Some(600_000));
    assert_eq!(
        estimate_api_equivalent_with_token_price(usage, Some(sparse)).micro_usd,
        1_800_000
    );
    raw["above512k"]["priority"] = serde_json::json!({
        "input": crate::pricing::MAX_MODEL_PRICE_MICRO_USD_PER_MILLION + 1
    });
    assert!(
        !serde_json::from_value::<ApiModelPriceOverride>(raw)
            .unwrap()
            .is_valid()
    );
}

#[test]
fn highest_schedule_for_the_applied_tier_only_overlays_its_base() {
    let quote = serde_json::from_value(serde_json::json!({
        "input": 5_000_000,
        "output": 2_000_000,
        "flex": { "input": 1_000_000, "output": 3_000_000 },
        "above100k": { "flex": { "output": 7_000_000 } },
        "above200k": { "flex": { "input": 0 } },
        "above512k": { "standard": { "input": 9_000_000 } }
    }))
    .unwrap();
    let usage = ApiEquivalentUsage {
        input_tokens: Some(600_000),
        output_tokens: Some(10),
        ..Default::default()
    }
    .with_observed_rates(Some("flex"), Some(600_000));

    assert_eq!(
        estimate_api_equivalent_with_token_price(usage, Some(quote)),
        ApiEquivalentSummary {
            micro_usd: 30,
            priced_tokens: 600_010,
            unpriced_tokens: 0,
        }
    );
}

#[test]
fn stored_manual_schedules_survive_roundtrip_and_follow_exact_request_boundary() {
    use crate::pricing::{LongContextRates, TokenPrice, TokenRateSet};
    let manual = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_000_000,
        output_micro_usd_per_million: 2_000_000,
        above_272k: LongContextRates {
            standard: TokenRateSet {
                input: Some(2_000_000),
                output: Some(4_000_000),
                ..Default::default()
            },
            flex: TokenRateSet {
                input: Some(500_000),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let restored: ApiModelPriceOverride =
        serde_json::from_str(&serde_json::to_string(&manual).unwrap()).unwrap();
    assert_eq!(restored, manual);
    assert_eq!(
        ApiModelPriceOverride::from(TokenPrice::from(restored)),
        manual
    );
    let estimate = |input, tier| {
        estimate_api_equivalent_with_token_price(
            ApiEquivalentUsage {
                input_tokens: Some(input),
                output_tokens: Some(100),
                total_tokens: Some(input + 100),
                ..Default::default()
            }
            .with_observed_rates(tier, Some(input)),
            Some(restored.into()),
        )
    };
    assert_eq!(estimate(272_000, None).micro_usd, 272_200);
    assert_eq!(estimate(272_001, None).micro_usd, 544_402);
    let flex = estimate(300_000, Some("flex"));
    assert_eq!(flex.micro_usd, 150_000);
    assert_eq!(flex.unpriced_tokens, 100);
    // Below the boundary no Flex rates are published.
    let below_boundary = estimate(100_000, Some("flex"));
    assert_eq!(
        (
            below_boundary.micro_usd,
            below_boundary.priced_tokens,
            below_boundary.unpriced_tokens
        ),
        (0, 0, 100_100)
    );
}
