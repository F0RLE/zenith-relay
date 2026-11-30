use super::*;
use crate::local_pool::{models::synthetic_responses_source, refresh::tests::account};
use zenith_relay_core::{
    WireApi,
    pricing::{PriceSource, PricingCatalog},
};

#[test]
fn usage_pricing_snapshot_preserves_account_families_and_source_prices() {
    let mut legacy = account();
    legacy.provider_family = None;
    let mut explicit = account();
    explicit.provider_family = Some("anthropic".into());
    let accounts = [legacy, explicit];
    let price = |input| ApiModelPriceOverride {
        input_micro_usd_per_million: input,
        cache_write_5m_micro_usd_per_million: Some(500_000),
        output_micro_usd_per_million: 1_000_000,
        ..Default::default()
    };
    let overrides = BTreeMap::from([("GLOBAL-ONLY".into(), price(300_000))]);
    let mut source = synthetic_responses_source();
    source.protocol_config.endpoint_hint = Some(WireApi::Messages);
    source
        .models
        .extend(["manual-only".into(), "global-only".into()]);
    source.pricing_provider = Some("synthetic".into());
    source.official_provider_family = Some("anthropic".into());
    source
        .detected_model_prices
        .insert("MODEL-A".into(), price(100_000));
    source.model_price_overrides.extend([
        ("model-a".into(), price(200_000)),
        ("MANUAL-ONLY".into(), price(200_000)),
    ]);
    let sources = [source];
    let metadata = ModelMetadataCatalog::empty();

    let families = account_pricing_families(&accounts).collect::<Vec<_>>();
    let context = pricing_context(&overrides, &sources, families, &metadata);
    assert_eq!(
        context,
        pricing_context(
            &overrides,
            &sources,
            account_pricing_families(&accounts),
            &metadata
        ),
    );
    assert_eq!(
        context.account_provider_families[&accounts[0].account.id],
        "openai"
    );
    assert_eq!(
        context.account_provider_families[&accounts[1].account.id],
        "anthropic"
    );

    let source_id = &sources[0].id;
    let source = &context.source_metadata[source_id];
    assert_eq!(source.pricing_provider.as_deref(), Some("synthetic"));
    assert_eq!(
        source.official_provider_family.as_deref(),
        Some("anthropic")
    );
    let evidence = context.source_evidence[source_id]["model-a"];
    assert_eq!(evidence.provider.unwrap().input, 100_000);
    assert_eq!(evidence.manual.unwrap().input, 200_000);
    let catalog = PricingCatalog::empty();
    for (model, price_source, input) in [
        ("model-a", PriceSource::Provider, 100_000),
        ("manual-only", PriceSource::Manual, 200_000),
        ("global-only", PriceSource::Manual, 300_000),
    ] {
        let resolved = context.candidate_price(&catalog, "source", source_id, Some(model));
        assert_eq!(resolved.source, price_source, "{model}");
        let quote = resolved.quote.unwrap();
        assert_eq!(quote.input, input, "{model}");
        assert_eq!(quote.cache_write_5m, Some(500_000), "{model}");
    }
}
