use super::*;
use crate::pricing::PriceSource;
use std::collections::BTreeSet;

#[test]
fn source_editor_prices_use_its_own_resolver_not_another_pool_member() {
    let catalog = PricingCatalog::from_litellm_json(
        r#"{"shared-model":{"litellm_provider":"openai","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}"#,
    )
    .unwrap();
    let mut first = source_summary("first", &["SHARED-model", "unknown-model"]);
    first.in_pool = false;
    first.excluded_models.push("disabled-model".into());
    let second = source_summary("second", &["shared-model"]);
    let mut account = account_summary(true, &["Shared-Model"]);
    account.id = second.id.clone();
    let reference = TokenPrice {
        input: 1_000_000,
        output: 2_000_000,
        ..Default::default()
    };
    let provider = TokenPrice {
        cache_write: Some(0),
        priority: crate::pricing::TokenRateSet {
            input: Some(160_000),
            ..Default::default()
        },
        ..test_token_price(80_000, 400_000)
    };
    let context = PricingContext {
        source_evidence: BTreeMap::from([(
            "second".into(),
            BTreeMap::from([(
                "shared-model".into(),
                PriceEvidence {
                    provider: Some(provider),
                    manual: None,
                },
            )]),
        )]),
        ..Default::default()
    };
    let mut sources = [first, second];
    let projection =
        pool_model_projection_with_pricing(&mut sources, &[account], &[], &catalog, &context);
    assert_eq!(projection.models.len(), 1);
    assert_eq!(projection.models[0].member_count, 2);
    assert_eq!(
        projection.models[0].token_price,
        Some(TokenPrice {
            priority: provider.priority,
            ..reference
        })
    );
    assert_eq!(projection.pricing_source, PricingSourceSummary::Mixed);

    let [first, second] = sources;
    assert_eq!(
        first.resolved_model_prices["shared-model"].quote,
        Some(reference)
    );
    assert_eq!(
        first.resolved_model_prices["shared-model"].source,
        PriceSource::LiteLlmExact
    );
    assert_eq!(first.resolved_model_prices["unknown-model"].quote, None);
    assert_eq!(first.resolved_model_prices["disabled-model"].quote, None);
    assert_eq!(
        second.resolved_model_prices["shared-model"].quote,
        Some(provider)
    );
    assert_eq!(
        second.resolved_model_prices["shared-model"].source,
        PriceSource::Provider
    );
    assert!(first.detected_model_prices.is_empty());
    assert!(first.model_price_overrides.is_empty());

    let mut encoded = serde_json::to_value(&first).unwrap();
    assert_eq!(
        encoded["resolvedModelPrices"]["shared-model"]["source"],
        "liteLlmExact"
    );
    encoded
        .as_object_mut()
        .unwrap()
        .remove("resolvedModelPrices");
    let legacy: SourceSummary = serde_json::from_value(encoded).unwrap();
    assert!(legacy.resolved_model_prices.is_empty());
}

#[test]
fn source_price_projection_preserves_manual_provenance_and_unlisted_saved_models() {
    let mut source = source_summary("manual", &[]);
    source.model_price_overrides.insert(
        "private-model".into(),
        ApiModelPriceOverride {
            input_micro_usd_per_million: 3_000_000,
            output_micro_usd_per_million: 4_000_000,
            ..Default::default()
        },
    );
    let manual = test_token_price(3_000_000, 4_000_000);
    let context = PricingContext {
        source_evidence: BTreeMap::from([(
            "manual".into(),
            BTreeMap::from([(
                "private-model".into(),
                PriceEvidence {
                    provider: None,
                    manual: Some(manual),
                },
            )]),
        )]),
        ..Default::default()
    };
    let mut sources = [source];
    pool_model_projection_with_pricing(&mut sources, &[], &[], &PricingCatalog::empty(), &context);
    let [source] = sources;
    assert_eq!(
        source.resolved_model_prices["private-model"].source,
        PriceSource::Manual
    );
    assert_eq!(
        source.resolved_model_prices["private-model"].quote,
        Some(manual)
    );
}

#[test]
fn pool_pricing_summary_reports_provider_evidence() {
    let source = source_summary("provider", &["gpt-test"]);
    let price = test_token_price(1_000_000, 2_000_000);
    let context = PricingContext {
        source_evidence: BTreeMap::from([(
            "provider".into(),
            BTreeMap::from([(
                "gpt-test".into(),
                PriceEvidence {
                    provider: Some(price),
                    manual: None,
                },
            )]),
        )]),
        ..Default::default()
    };

    assert_eq!(
        pool_model_projection_with_pricing(
            &mut [source],
            &[],
            &[],
            &PricingCatalog::empty(),
            &context,
        )
        .pricing_source,
        PricingSourceSummary::Provider
    );
}
#[test]
fn pool_model_price_keeps_messages_cache_creation_when_generic_route_wins_order() {
    let generic = source_summary("a-generic", &["claude-test"]);
    let mut messages = source_summary("z-messages", &["claude-test"]);
    messages.wire_api = WireApi::Messages;
    messages.protocol_bindings = vec![SourceProtocolBinding {
        wire_api: WireApi::Messages,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: vec!["claude-test".into()],
    }];
    let generic_price = TokenPrice {
        input: 1_000_000,
        cache_read: Some(100_000),
        cache_write_5m: None,
        cache_write_1h: None,
        cache_write: Some(0),
        output: 2_000_000,
        flex: crate::pricing::TokenRateSet::EMPTY,
        priority: crate::pricing::TokenRateSet::EMPTY,
        above_200k: crate::pricing::LongContextRates::EMPTY,
        above_272k: crate::pricing::LongContextRates::EMPTY,
        above_512k: crate::pricing::LongContextRates {
            standard: crate::pricing::TokenRateSet {
                input: Some(0),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let messages_price = TokenPrice {
        cache_write: Some(3_000_000),
        cache_write_5m: Some(1_250_000),
        cache_write_1h: Some(2_500_000),
        flex: crate::pricing::TokenRateSet {
            input: Some(500_000),
            ..Default::default()
        },
        priority: crate::pricing::TokenRateSet {
            output: Some(4_000_000),
            ..Default::default()
        },
        above_200k: crate::pricing::LongContextRates {
            standard: crate::pricing::TokenRateSet {
                input: Some(2_000_000),
                ..Default::default()
            },
            ..Default::default()
        },
        above_512k: crate::pricing::LongContextRates {
            standard: crate::pricing::TokenRateSet {
                input: Some(4_000_000),
                output: Some(8_000_000),
                ..Default::default()
            },
            ..Default::default()
        },
        ..generic_price
    };
    let context = PricingContext {
        source_metadata: BTreeMap::from([
            (
                "a-generic".into(),
                SourcePricingMetadata {
                    cache_write_models: BTreeSet::new(),
                    ..Default::default()
                },
            ),
            (
                "z-messages".into(),
                SourcePricingMetadata {
                    cache_write_models: BTreeSet::from(["claude-test".into()]),
                    ..Default::default()
                },
            ),
        ]),
        source_evidence: BTreeMap::from([
            (
                "a-generic".into(),
                BTreeMap::from([(
                    "claude-test".into(),
                    PriceEvidence {
                        provider: Some(generic_price),
                        manual: None,
                    },
                )]),
            ),
            (
                "z-messages".into(),
                BTreeMap::from([(
                    "claude-test".into(),
                    PriceEvidence {
                        provider: Some(messages_price),
                        manual: None,
                    },
                )]),
            ),
        ]),
        ..Default::default()
    };

    let mut sources = [messages, generic];
    let models = pool_model_projection_with_pricing(
        &mut sources,
        &[],
        &[],
        &PricingCatalog::empty(),
        &context,
    )
    .models;

    assert_eq!(models.len(), 1);
    assert_eq!(
        models[0].cache_write_5m_micro_usd_per_million,
        Some(1_250_000)
    );
    assert_eq!(
        models[0].cache_write_1h_micro_usd_per_million,
        Some(2_500_000)
    );
    assert_eq!(
        models[0].token_price,
        Some(TokenPrice {
            cache_write: generic_price.cache_write,
            above_512k: generic_price.above_512k,
            ..messages_price
        })
    );
    assert_eq!(
        sources[0].resolved_model_prices["claude-test"].quote,
        Some(messages_price)
    );
    assert_eq!(
        sources[1].resolved_model_prices["claude-test"].quote,
        Some(generic_price)
    );
}
#[test]
fn pool_pricing_summary_reports_manual_evidence_when_catalog_is_unpriced() {
    let source = source_summary("manual", &["private-model"]);
    let price = test_token_price(3_000_000, 4_000_000);
    let context = PricingContext {
        source_evidence: BTreeMap::from([(
            "manual".into(),
            BTreeMap::from([(
                "private-model".into(),
                PriceEvidence {
                    provider: None,
                    manual: Some(price),
                },
            )]),
        )]),
        ..Default::default()
    };

    assert_eq!(
        pool_model_projection_with_pricing(
            &mut [source],
            &[],
            &[],
            &PricingCatalog::empty(),
            &context,
        )
        .pricing_source,
        PricingSourceSummary::Manual
    );
}
#[test]
fn pool_pricing_summary_reports_mixed_provenance_and_unpriced_pool() {
    let provider = source_summary("provider", &["gpt-test"]);
    let manual = source_summary("manual", &["private-model"]);
    let unknown = source_summary("unknown", &["future-model"]);
    let context = PricingContext {
        source_evidence: BTreeMap::from([
            (
                "provider".into(),
                BTreeMap::from([(
                    "gpt-test".into(),
                    PriceEvidence {
                        provider: Some(test_token_price(1_000_000, 2_000_000)),
                        manual: None,
                    },
                )]),
            ),
            (
                "manual".into(),
                BTreeMap::from([(
                    "private-model".into(),
                    PriceEvidence {
                        provider: None,
                        manual: Some(test_token_price(3_000_000, 4_000_000)),
                    },
                )]),
            ),
        ]),
        ..Default::default()
    };
    let catalog = PricingCatalog::empty();

    assert_eq!(
        pool_model_projection_with_pricing(&mut [provider, manual], &[], &[], &catalog, &context)
            .pricing_source,
        PricingSourceSummary::Mixed
    );
    assert_eq!(
        pool_model_projection_with_pricing(&mut [unknown], &[], &[], &catalog, &context)
            .pricing_source,
        PricingSourceSummary::Unpriced
    );
}
#[test]
fn pool_pricing_includes_binding_only_models_but_excludes_sources_outside_the_pool() {
    let mut configured = source_summary("configured", &["gpt-test"]);
    configured.enabled = false;
    configured.protocol_bindings.push(SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: vec!["binding-only".into()],
    });
    let mut outside_pool = source_summary("outside", &["outside-model"]);
    outside_pool.in_pool = false;
    let price = test_token_price(1_000_000, 2_000_000);
    let binding_price = test_token_price(3_000_000, 4_000_000);
    let context = PricingContext {
        source_evidence: BTreeMap::from([
            (
                "configured".into(),
                BTreeMap::from([
                    (
                        "gpt-test".into(),
                        PriceEvidence {
                            provider: Some(price),
                            manual: None,
                        },
                    ),
                    (
                        "binding-only".into(),
                        PriceEvidence {
                            provider: Some(binding_price),
                            manual: None,
                        },
                    ),
                ]),
            ),
            (
                "outside".into(),
                BTreeMap::from([(
                    "outside-model".into(),
                    PriceEvidence {
                        provider: None,
                        manual: Some(price),
                    },
                )]),
            ),
        ]),
        ..Default::default()
    };

    let mut sources = [configured, outside_pool];
    let result = pool_model_projection_with_pricing(
        &mut sources,
        &[],
        &[],
        &PricingCatalog::empty(),
        &context,
    );
    assert_eq!(result.pricing_source, PricingSourceSummary::Provider);
    assert_eq!(
        result
            .models
            .iter()
            .map(|model| (model.id.as_str(), model.token_price))
            .collect::<Vec<_>>(),
        [
            ("gpt-test", Some(price)),
            ("binding-only", Some(binding_price))
        ]
    );
    assert!(
        !sources[0]
            .resolved_model_prices
            .contains_key("binding-only")
    );
    assert_eq!(
        sources[1].resolved_model_prices["outside-model"].source,
        PriceSource::Manual
    );
}

#[test]
fn combined_pool_projection_keeps_all_member_provenance_and_current_prices() {
    let catalog = PricingCatalog::empty();
    let mut provider = source_summary("a-provider", &["shared", "source-only"]);
    provider.enabled = false;
    provider.secret_available = false;
    let manual = source_summary("z-manual", &["SHARED"]);
    let mut outside = source_summary("outside", &["outside-model"]);
    outside.in_pool = false;
    let mut sources = [provider, manual, outside];
    let accounts = [account_summary(true, &["SHARED", "account-only"])];
    let price = test_token_price(1_000_000, 2_000_000);
    let context = PricingContext {
        source_evidence: BTreeMap::from([
            (
                "a-provider".into(),
                BTreeMap::from([(
                    "shared".into(),
                    PriceEvidence {
                        provider: Some(price),
                        manual: None,
                    },
                )]),
            ),
            (
                "z-manual".into(),
                BTreeMap::from([(
                    "shared".into(),
                    PriceEvidence {
                        provider: None,
                        manual: Some(test_token_price(3_000_000, 4_000_000)),
                    },
                )]),
            ),
        ]),
        ..Default::default()
    };
    let projection = pool_model_projection_with_pricing(
        &mut sources,
        &accounts,
        &["shared".into()],
        &catalog,
        &context,
    );
    assert_eq!(projection.pricing_source, PricingSourceSummary::Mixed);
    assert_eq!(
        projection
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["SHARED", "account-only", "source-only"]
    );
    let shared = &projection.models[0];
    assert_eq!(shared.member_count, 3);
    assert!(!shared.enabled);
    assert_eq!(shared.token_price, Some(price));
    assert!(shared.protocol_routes.is_empty());
    assert_eq!(
        sources[0].resolved_model_prices["shared"].quote,
        Some(price)
    );
    for context in [&PricingContext::default(), &context] {
        let empty = pool_model_projection_with_pricing(&mut [], &[], &[], &catalog, context);
        assert!(empty.models.is_empty());
        assert_eq!(empty.pricing_source, PricingSourceSummary::Unpriced);
    }
    let unpriced = pool_model_projection_with_pricing(
        &mut sources,
        &accounts,
        &[],
        &catalog,
        &PricingContext::default(),
    );
    assert_eq!(unpriced.pricing_source, PricingSourceSummary::Unpriced);
    assert!(
        unpriced
            .models
            .iter()
            .all(|model| model.token_price.is_none())
    );
    assert_eq!(sources[0].resolved_model_prices["shared"].quote, None);
    assert_eq!(sources[1].resolved_model_prices["shared"].quote, None);
}
