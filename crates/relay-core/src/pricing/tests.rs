use super::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

mod lookup;
mod performance;

#[test]
fn partial_supplier_rates_keep_missing_and_zero_distinct_from_a_complete_quote() {
    let partial = json!({"cacheWrite30m":0, "cacheWrite12h":7});
    let rates: TokenRateSet = serde_json::from_value(partial.clone()).unwrap();
    assert_eq!(
        rates,
        TokenRateSet {
            cache_write_30m: Some(0),
            cache_write_12h: Some(7),
            ..TokenRateSet::EMPTY
        }
    );
    assert_eq!(serde_json::to_value(rates).unwrap(), partial);
    for missing in [json!({"input":0}), json!({"output":0})] {
        assert!(serde_json::from_value::<TokenPrice>(missing).is_err());
    }
    let price = json!({"input":0, "output":7, "priority":partial});
    let quote: TokenPrice = serde_json::from_value(price.clone()).unwrap();
    assert_eq!(serde_json::to_value(quote).unwrap(), price);
}

#[test]
fn standard_quote_validates_every_rate_without_requiring_cache_prices() {
    let max = MAX_MODEL_PRICE_MICRO_USD_PER_MILLION;
    let base = json!({"input": 0, "output": max});
    assert!(
        serde_json::from_value::<TokenPrice>(base.clone())
            .unwrap()
            .is_valid()
    );

    for field in [
        "input",
        "output",
        "cacheRead",
        "cacheWrite5m",
        "cacheWrite1h",
        "cacheWrite",
    ] {
        let mut raw = base.clone();
        raw[field] = json!(max + 1);
        assert!(
            !serde_json::from_value::<TokenPrice>(raw)
                .unwrap()
                .is_valid(),
            "{field}"
        );
    }
}

#[test]
fn resolves_provider_exact_then_canonical_then_manual() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "openrouter/gpt-test": {
                "litellm_provider": "openrouter",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            },
            "gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 3e-6,
                "output_cost_per_token": 4e-6
            }
        }),
        Some("sha256:test".into()),
        Some(10),
        true,
    )
    .unwrap();
    let manual = TokenPrice {
        input: 9,
        cache_read: None,
        cache_write_5m: None,
        cache_write_1h: None,
        output: 9,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        above_200k: LongContextRates::EMPTY,
        above_272k: LongContextRates::EMPTY,
        ..Default::default()
    };
    let exact = catalog.resolve_source(
        "gpt-test",
        Some("openrouter"),
        Some("openai"),
        None,
        Some(manual),
    );
    assert_eq!(exact.source, PriceSource::LiteLlmExact);
    assert_eq!(exact.quote.unwrap().input, 1_000_000);
    let account = catalog.resolve_account("gpt-test", Some("openai"));
    assert_eq!(account.source, PriceSource::LiteLlmCanonical);
    assert_eq!(account.quote.unwrap().input, 3_000_000);
}

#[test]
fn account_family_isolation_does_not_use_other_provider() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({"claude-sonnet": {
            "litellm_provider": "anthropic",
            "input_cost_per_token": 3e-6,
            "output_cost_per_token": 15e-6
        }}),
        None,
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        catalog
            .resolve_account("claude-sonnet", Some("openai"))
            .source,
        PriceSource::Unpriced
    );
}

#[test]
fn conflicting_case_variants_are_not_silently_overwritten() {
    let catalog = PricingCatalog::from_litellm_payload(
            &json!({
                "GPT-Test": {"litellm_provider": "openai", "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6},
                "gpt-test": {"litellm_provider": "openai", "input_cost_per_token": 3e-6, "output_cost_per_token": 4e-6}
            }),
            None,
            None,
            false,
        )
        .unwrap();
    assert!(catalog.conflicts.contains("gpt-test"));
    assert_eq!(
        catalog.resolve_account("gpt-test", Some("openai")).source,
        PriceSource::Unpriced
    );
}

#[test]
fn equivalent_qualified_and_unqualified_aliases_resolve_for_accounts() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6,
                "input_cost_per_token_flex": 1e-6
            },
            "openai/gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6,
                "input_cost_per_token_flex": 1e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();

    assert!(catalog.conflicts.is_empty());
    let resolved = catalog.resolve_account("gpt-test", Some("openai"));
    assert_eq!(resolved.source, PriceSource::LiteLlmCanonical);
    let quote = resolved.quote.unwrap();
    assert_eq!(quote.input, 1_000_000);
    assert_eq!(quote.flex.input, Some(1_000_000));
}

#[test]
fn canonical_matching_accepts_a_qualified_model_id() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();

    let resolved = catalog.resolve_account("openai/gpt-test", Some("openai"));
    assert_eq!(resolved.source, PriceSource::LiteLlmCanonical);
    assert_eq!(resolved.quote.unwrap().input, 1_000_000);
}

#[test]
fn conflicting_canonical_aliases_are_left_unpriced() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            },
            "openai/gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6,
                "cache_read_input_token_cost_above_512k_tokens_ultrafast": 0
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();

    assert_eq!(
        catalog.resolve_account("gpt-test", Some("openai")).source,
        PriceSource::Unpriced
    );
}

#[test]
fn explicit_provider_is_required_for_provider_specific_exact_prices() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "gpt-test": {
                "litellm_provider": "openrouter",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();
    let manual = TokenPrice {
        input: 9,
        cache_read: None,
        cache_write_5m: None,
        cache_write_1h: None,
        output: 9,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        above_200k: LongContextRates::EMPTY,
        above_272k: LongContextRates::EMPTY,
        ..Default::default()
    };

    let exact = catalog.resolve_source("openrouter/gpt-test", Some("openrouter"), None, None, None);
    assert_eq!(exact.source, PriceSource::LiteLlmExact);
    assert_eq!(exact.quote.unwrap().input, 1_000_000);

    let isolated = catalog.resolve_source("gpt-test", Some("openai"), None, None, Some(manual));
    assert_eq!(isolated.source, PriceSource::Manual);
    assert_eq!(isolated.quote.unwrap(), manual);
}

#[test]
fn qualified_exact_match_cannot_cross_provider_namespaces() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "openrouter/router-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();

    let resolved = catalog.resolve_source("router-test", Some("openrouter"), None, None, None);
    assert_eq!(resolved.source, PriceSource::Unpriced);
}

#[test]
fn known_model_family_uses_the_official_catalog_without_source_identity() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "xai/grok-4.7": {
                "litellm_provider": "xai",
                "input_cost_per_token": 2e-6,
                "cache_read_input_token_cost": 5e-7,
                "output_cost_per_token": 6e-6
            },
            "xai/grok-9": {
                "litellm_provider": "xai",
                "input_cost_per_token": 4e-6,
                "output_cost_per_token": 8e-6
            },
            "openrouter/x-ai/grok-9": {
                "litellm_provider": "openrouter",
                "input_cost_per_token": 9e-6,
                "output_cost_per_token": 9e-6
            },
            "claude-opus-9": {
                "litellm_provider": "anthropic",
                "input_cost_per_token": 5e-6,
                "output_cost_per_token": 25e-6
            },
            "gemini/gemini-9-pro": {
                "litellm_provider": "gemini",
                "input_cost_per_token": 2e-6,
                "output_cost_per_token": 12e-6
            },
            "codex-9": {
                "litellm_provider": "openai",
                "input_cost_per_token": 3e-6,
                "output_cost_per_token": 12e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();

    let grok = catalog.resolve_source("grok-4.7", None, None, None, None);
    assert_eq!(grok.source, PriceSource::LiteLlmCanonical);
    assert_eq!(grok.quote.unwrap().input, 2_000_000);
    assert_eq!(grok.quote.unwrap().cache_read, Some(500_000));
    let qualified = catalog.resolve_source("xai/grok-4.7", None, Some("openai"), None, None);
    assert_eq!(qualified.quote.unwrap().input, 2_000_000);
    let future = catalog.resolve_source("grok-9", None, None, None, None);
    assert_eq!(future.source, PriceSource::LiteLlmCanonical);
    assert_eq!(future.quote.unwrap().input, 4_000_000);
    assert_eq!(
        catalog
            .resolve_source("claude-opus-9", None, None, None, None)
            .quote
            .unwrap()
            .input,
        5_000_000
    );
    assert_eq!(
        catalog
            .resolve_source("gemini-9-pro", None, None, None, None)
            .quote
            .unwrap()
            .input,
        2_000_000
    );
    assert_eq!(
        catalog
            .resolve_source("codex-9", None, None, None, None)
            .quote
            .unwrap()
            .input,
        3_000_000
    );
}

#[test]
fn provider_price_replaces_the_official_model_family_price() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "xai/grok-4.7": {
                "litellm_provider": "xai",
                "input_cost_per_token": 2e-6,
                "output_cost_per_token": 6e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();
    let provider = TokenPrice {
        input: 100_000,
        cache_read: Some(20_000),
        cache_write_5m: None,
        cache_write_1h: None,
        output: 200_000,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        above_200k: LongContextRates::EMPTY,
        above_272k: LongContextRates::EMPTY,
        ..Default::default()
    };
    let resolved = catalog.resolve_source("grok-4.7", None, None, Some(provider), None);
    assert_eq!(resolved.source, PriceSource::Provider);
    assert_eq!(resolved.quote, Some(provider));
}

#[test]
fn unknown_model_keeps_an_explicit_family_and_then_manual_price() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "openai/private-model": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();
    let manual = TokenPrice {
        input: 9,
        cache_read: None,
        cache_write_5m: None,
        cache_write_1h: None,
        output: 9,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        above_200k: LongContextRates::EMPTY,
        above_272k: LongContextRates::EMPTY,
        ..Default::default()
    };
    let declared =
        catalog.resolve_source("private-model", None, Some("openai"), None, Some(manual));
    assert_eq!(declared.source, PriceSource::LiteLlmCanonical);
    let unresolved = catalog.resolve_source("private-model", None, None, None, Some(manual));
    assert_eq!(unresolved.source, PriceSource::Manual);
}

#[test]
fn pricing_context_normalizes_source_ids_but_keeps_account_policy_isolated() {
    let catalog = PricingCatalog::from_litellm_payload(
        &json!({
            "gpt-test": {
                "litellm_provider": "openai",
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 2e-6
            }
        }),
        None,
        None,
        false,
    )
    .unwrap();
    let provider = TokenPrice {
        input: 7,
        cache_read: None,
        cache_write_5m: None,
        cache_write_1h: None,
        output: 7,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        above_200k: LongContextRates::EMPTY,
        above_272k: LongContextRates::EMPTY,
        ..Default::default()
    };
    let context = PricingContext {
        account_provider_families: BTreeMap::from([("acct".into(), "openrouter".into())]),
        source_metadata: BTreeMap::from([(
            "source".into(),
            SourcePricingMetadata {
                pricing_provider: Some("openrouter".into()),
                official_provider_family: None,
                cache_write_models: BTreeSet::new(),
            },
        )]),
        source_evidence: BTreeMap::from([(
            "source".into(),
            BTreeMap::from([(
                "GPT-TEST".to_ascii_lowercase(),
                PriceEvidence {
                    provider: Some(provider),
                    manual: None,
                },
            )]),
        )]),
        global_manual_prices: BTreeMap::new(),
    };

    let source = context.candidate_price(&catalog, "source", "SOURCE", Some("gpt-test"));
    assert_eq!(source.source, PriceSource::Provider);
    assert_eq!(source.quote.unwrap(), provider);
    for client in crate::WireApi::ALL {
        for upstream in crate::WireApi::ALL {
            let adapter = crate::SourceAdapter::between(client, upstream).unwrap();
            let candidate_id = format!("source::{}", adapter.route_suffix(client));
            let price =
                context.candidate_price(&catalog, "source", &candidate_id, Some("gpt-test"));
            assert_eq!(price.source, PriceSource::Provider, "{candidate_id}");
            assert_eq!(price.quote, Some(provider), "{candidate_id}");
        }
    }
    let account = context.candidate_price(&catalog, "account", "acct", Some("gpt-test"));
    assert_eq!(account.source, PriceSource::Unpriced);
}

#[test]
fn cache_creation_price_requires_a_messages_model_route() {
    let price = TokenPrice {
        input: 1_000_000,
        cache_read: Some(100_000),
        cache_write_5m: Some(1_250_000),
        cache_write_1h: Some(2_500_000),
        output: 2_000_000,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        above_200k: LongContextRates::EMPTY,
        above_272k: LongContextRates::EMPTY,
        ..Default::default()
    };
    let context = PricingContext {
        source_metadata: BTreeMap::from([
            (
                "generic".into(),
                SourcePricingMetadata {
                    cache_write_models: BTreeSet::new(),
                    ..Default::default()
                },
            ),
            (
                "messages".into(),
                SourcePricingMetadata {
                    cache_write_models: BTreeSet::from(["claude-test".into()]),
                    ..Default::default()
                },
            ),
        ]),
        source_evidence: BTreeMap::from([
            (
                "generic".into(),
                BTreeMap::from([(
                    "claude-test".into(),
                    PriceEvidence {
                        provider: Some(price),
                        manual: None,
                    },
                )]),
            ),
            (
                "messages".into(),
                BTreeMap::from([(
                    "claude-test".into(),
                    PriceEvidence {
                        provider: Some(price),
                        manual: None,
                    },
                )]),
            ),
        ]),
        ..Default::default()
    };
    let catalog = PricingCatalog::empty();

    let generic = context.candidate_price(&catalog, "source", "generic", Some("claude-test"));
    assert_eq!(generic.quote.unwrap().cache_write_5m, None);
    assert_eq!(generic.quote.unwrap().cache_write_1h, None);

    let messages = context.candidate_price(&catalog, "source", "messages", Some("claude-test"));
    assert_eq!(messages.quote.unwrap().cache_write_5m, Some(1_250_000));
    assert_eq!(messages.quote.unwrap().cache_write_1h, Some(2_500_000));
}

#[test]
fn pricing_identity_is_canonical_and_bounded() {
    assert_eq!(normalize_pricing_identity(None).unwrap(), None);
    assert_eq!(
        normalize_pricing_identity(Some(" OpenRouter ".into()))
            .unwrap()
            .as_deref(),
        Some("openrouter")
    );
    assert_eq!(
        normalize_pricing_identity(Some("official.provider_family-1".into()))
            .unwrap()
            .as_deref(),
        Some("official.provider_family-1")
    );
    assert!(normalize_pricing_identity(Some("   ".into())).is_err());
    assert!(normalize_pricing_identity(Some("has space".into())).is_err());
    assert!(normalize_pricing_identity(Some("a".repeat(129))).is_err());
}
