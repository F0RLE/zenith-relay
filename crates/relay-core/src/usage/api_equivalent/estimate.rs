use super::{
    ApiEquivalentBreakdown, ApiEquivalentSummary, ApiEquivalentUsage, ApiModelPriceOverride,
};
use crate::{
    is_valid_model_id, model_id_key,
    pricing::{
        PriceSource, PricingCatalog, PricingContext, PricingMetadata, PricingSourceSummary,
        TokenPrice, TokenRateSet,
    },
};
use std::{collections::BTreeMap, sync::OnceLock};

impl ApiModelPriceOverride {
    pub fn from_optional_fields(
        input_price: Option<u64>,
        cache_read_price: Option<u64>,
        short_cache_write_price: Option<u64>,
        long_cache_write_price: Option<u64>,
        output_price: Option<u64>,
    ) -> Result<Option<Self>, &'static str> {
        match (
            input_price,
            cache_read_price,
            short_cache_write_price,
            long_cache_write_price,
            output_price,
        ) {
            (
                Some(input_price),
                cache_read_price,
                short_cache_write_price,
                long_cache_write_price,
                Some(output_price),
            ) => {
                let price = Self {
                    input_micro_usd_per_million: input_price,
                    cached_input_micro_usd_per_million: cache_read_price,
                    cache_write_5m_micro_usd_per_million: short_cache_write_price,
                    cache_write_1h_micro_usd_per_million: long_cache_write_price,
                    output_micro_usd_per_million: output_price,
                    ..Default::default()
                };
                price
                    .is_valid()
                    .then_some(Some(price))
                    .ok_or("model prices must be valid")
            }
            (None, None, None, None, None) => Ok(None),
            _ => Err("model prices must be valid"),
        }
    }

    pub fn is_valid(&self) -> bool {
        TokenPrice::from(*self).is_valid()
    }
}

impl From<ApiModelPriceOverride> for TokenPrice {
    fn from(price: ApiModelPriceOverride) -> Self {
        Self {
            input: price.input_micro_usd_per_million,
            // An absent cache tariff is intentionally preserved. In
            // particular, it must never inherit the ordinary input tariff.
            cache_read: price.cached_input_micro_usd_per_million,
            cache_write_5m: price.cache_write_5m_micro_usd_per_million,
            cache_write_1h: price.cache_write_1h_micro_usd_per_million,
            cache_write: price.cache_write_micro_usd_per_million,
            output: price.output_micro_usd_per_million,
            flex: price.flex,
            priority: price.priority,
            ultrafast: price.ultrafast,
            above_100k: price.above_100k,
            above_128k: price.above_128k,
            above_200k: price.above_200k,
            above_272k: price.above_272k,
            above_512k: price.above_512k,
        }
    }
}

impl From<TokenPrice> for ApiModelPriceOverride {
    fn from(price: TokenPrice) -> Self {
        Self {
            input_micro_usd_per_million: price.input,
            cached_input_micro_usd_per_million: price.cache_read,
            cache_write_5m_micro_usd_per_million: price.cache_write_5m,
            cache_write_1h_micro_usd_per_million: price.cache_write_1h,
            cache_write_micro_usd_per_million: price.cache_write,
            output_micro_usd_per_million: price.output,
            flex: price.flex,
            priority: price.priority,
            ultrafast: price.ultrafast,
            above_100k: price.above_100k,
            above_128k: price.above_128k,
            above_200k: price.above_200k,
            above_272k: price.above_272k,
            above_512k: price.above_512k,
        }
    }
}

pub fn normalize_model_price_overrides(
    prices: BTreeMap<String, ApiModelPriceOverride>,
) -> Result<BTreeMap<String, ApiModelPriceOverride>, &'static str> {
    validate_model_price_overrides(&prices)?;
    Ok(normalize_model_price_keys(prices))
}

pub fn validate_model_price_overrides(
    prices: &BTreeMap<String, ApiModelPriceOverride>,
) -> Result<(), &'static str> {
    for (model_id, price) in prices {
        if !is_valid_model_id(model_id.trim()) || !price.is_valid() {
            return Err("model price override is invalid");
        }
    }
    Ok(())
}

/// Rekeys stored prices separately from validation. The last entry in the
/// original key order wins when legacy spellings collide.
pub fn normalize_model_price_keys(
    prices: BTreeMap<String, ApiModelPriceOverride>,
) -> BTreeMap<String, ApiModelPriceOverride> {
    let mut normalized = BTreeMap::new();
    for (model_id, price) in prices {
        normalized.insert(model_id_key(&model_id), price);
    }
    normalized
}

/// Computes the total and its components from one quote. A missing cache rate
/// leaves only that component unpriced.
pub(super) fn estimate_api_equivalent_breakdown_with_token_price(
    usage: ApiEquivalentUsage,
    quote: Option<TokenPrice>,
) -> (ApiEquivalentSummary, ApiEquivalentBreakdown) {
    let input_tokens = usage.input_tokens;
    let output_tokens = usage.output_tokens;
    let cache_read_tokens = usage
        .cached_input_tokens
        .map(|cached_tokens| cached_tokens.min(input_tokens.unwrap_or(cached_tokens)));
    let cache_read_tokens = cache_read_tokens.unwrap_or_default();
    let mut uncached_input_tokens =
        input_tokens.map(|input| input.saturating_sub(cache_read_tokens));
    let write_buckets = [
        usage.cache_write_5m_tokens,
        usage.cache_write_1h_tokens,
        usage.unknown_cache_write_tokens,
    ];
    // All cache buckets share one remaining-input budget, in a stable order.
    // Unknown/mixed windows stay in their own generic/unsplit bucket.
    let cache_write_tokens = write_buckets.map(|tokens| {
        let count = tokens.unwrap_or_default();
        let count = count.min(uncached_input_tokens.unwrap_or(count));
        if let Some(remaining) = uncached_input_tokens.as_mut() {
            *remaining -= count;
        }
        count
    });
    let measured_input_tokens = input_tokens.unwrap_or_else(|| {
        cache_write_tokens
            .into_iter()
            .fold(cache_read_tokens, u64::saturating_add)
    });
    let measured_tokens = measured_input_tokens.saturating_add(output_tokens.unwrap_or_default());
    let total_tokens = usage
        .total_tokens
        .unwrap_or(measured_tokens)
        .max(measured_tokens);

    let rates = quote
        .as_ref()
        .map(|quote| rates_for(quote, usage.price_class, usage.context_band))
        .unwrap_or_default();
    let uncached_input = component_value(uncached_input_tokens, rates.input);
    let cache_read = component_value(
        usage.cached_input_tokens.map(|_| cache_read_tokens),
        rates.cache_read,
    );
    // A generic provider rate is not an inferred TTL. If the quote also has
    // window-specific alternatives, an unsplit write remains ambiguous.
    let unsplit_write_rate = rates.cache_write.filter(|generic| {
        [rates.cache_write_5m, rates.cache_write_1h]
            .into_iter()
            .flatten()
            .all(|rate| rate == *generic)
    });
    let write_rates = [
        rates.cache_write_5m.or(rates.cache_write),
        rates.cache_write_1h.or(rates.cache_write),
        unsplit_write_rate,
    ];
    let cache_write = sum_component_values(std::array::from_fn::<_, 3, _>(|index| {
        component_value(
            write_buckets[index].map(|_| cache_write_tokens[index]),
            write_rates[index],
        )
    }));
    let input = sum_component_values([uncached_input, cache_read, cache_write]);
    let output = component_value(output_tokens, rates.output);
    let mut summary = sum_component_values([input, output]).unwrap_or_default();
    summary.unpriced_tokens = total_tokens.saturating_sub(summary.priced_tokens);
    (
        summary,
        ApiEquivalentBreakdown {
            input,
            uncached_input,
            cache_read,
            cache_write,
            output,
            image: None,
        },
    )
}

pub(super) fn component_value(
    tokens: Option<u64>,
    rate: Option<u64>,
) -> Option<ApiEquivalentSummary> {
    tokens.map(|tokens| match rate {
        Some(rate) => ApiEquivalentSummary {
            micro_usd: token_cost(tokens, rate),
            priced_tokens: tokens,
            unpriced_tokens: 0,
        },
        None => ApiEquivalentSummary {
            unpriced_tokens: tokens,
            ..Default::default()
        },
    })
}

pub(super) fn sum_component_values<const N: usize>(
    values: [Option<ApiEquivalentSummary>; N],
) -> Option<ApiEquivalentSummary> {
    values.into_iter().flatten().reduce(|mut sum, value| {
        sum.merge(value);
        sum
    })
}

/// Prices one usage query against one catalog snapshot.
///
/// Desktop and server both keep their own SQL. This type owns only the shared
/// decision: which catalog price applies, what that usage is worth, and which
/// revision key invalidates a derived cache.
pub struct CatalogPriceResolver<'a> {
    pub(super) catalog: &'a PricingCatalog,
    pub(super) context: &'a PricingContext,
    revision: OnceLock<String>,
}

impl<'a> CatalogPriceResolver<'a> {
    pub fn new(catalog: &'a PricingCatalog, context: &'a PricingContext) -> Self {
        Self {
            catalog,
            context,
            revision: OnceLock::new(),
        }
    }

    pub fn estimate(
        &self,
        candidate_kind: &str,
        candidate_id: &str,
        model: Option<&str>,
        usage: ApiEquivalentUsage,
    ) -> ApiEquivalentSummary {
        self.estimate_with_source(candidate_kind, candidate_id, model, usage)
            .0
    }

    pub fn estimate_with_source(
        &self,
        candidate_kind: &str,
        candidate_id: &str,
        model: Option<&str>,
        usage: ApiEquivalentUsage,
    ) -> (ApiEquivalentSummary, PriceSource) {
        let (estimate, _, source) = self.estimate_text(candidate_kind, candidate_id, model, usage);
        (estimate, source)
    }

    pub fn estimate_breakdown(
        &self,
        candidate_kind: &str,
        candidate_id: &str,
        model: Option<&str>,
        usage: ApiEquivalentUsage,
    ) -> (ApiEquivalentSummary, ApiEquivalentBreakdown) {
        let (estimate, breakdown, _) =
            self.estimate_text(candidate_kind, candidate_id, model, usage);
        (estimate, breakdown)
    }

    fn estimate_text(
        &self,
        candidate_kind: &str,
        candidate_id: &str,
        model: Option<&str>,
        usage: ApiEquivalentUsage,
    ) -> (ApiEquivalentSummary, ApiEquivalentBreakdown, PriceSource) {
        let resolved =
            self.context
                .candidate_price(self.catalog, candidate_kind, candidate_id, model);
        let (estimate, breakdown) =
            estimate_api_equivalent_breakdown_with_token_price(usage, resolved.quote);
        (estimate, breakdown, resolved.source)
    }

    /// Only derived caches need a fingerprint of the entire pricing context.
    pub fn revision_key(&self) -> &str {
        self.revision
            .get_or_init(|| self.context.revision_key(self.catalog))
    }

    pub fn pricing_metadata(
        &self,
        equivalent_summary: ApiEquivalentSummary,
        sources: &[PriceSource],
    ) -> PricingMetadata {
        PricingMetadata::for_catalog(
            self.catalog,
            PricingSourceSummary::from_sources(sources.iter().copied()),
            equivalent_summary.unpriced_tokens,
        )
    }
}

fn token_cost(tokens: u64, micro_usd_per_million: u64) -> u64 {
    let numerator = u128::from(tokens)
        .saturating_mul(u128::from(micro_usd_per_million))
        .saturating_add(500_000);
    u64::try_from(numerator / 1_000_000).unwrap_or(u64::MAX)
}

/// Picks the published schedule for one tier and prompt band.
///
/// Missing tier prices stay unpriced. Long-context fields overlay that tier's
/// base fields; the highest published threshold exceeded by the request wins.
fn rates_for(
    quote: &TokenPrice,
    class: super::UsagePriceClass,
    band: super::UsageContextBand,
) -> TokenRateSet {
    use super::UsagePriceClass;
    let rates = match class {
        UsagePriceClass::Standard => quote.standard_rates(),
        UsagePriceClass::Flex => quote.flex,
        UsagePriceClass::Priority => quote.priority,
        UsagePriceClass::Ultrafast => quote.ultrafast,
        UsagePriceClass::Unknown => return TokenRateSet::EMPTY,
    };
    quote
        .context_schedules()
        .into_iter()
        .filter(|(candidate, _)| candidate.threshold() <= band.threshold())
        .find_map(|(_, rates)| band_rates(rates, class))
        .map_or(rates, |above| rates.overlay(above))
}

fn band_rates(
    rates: &crate::pricing::LongContextRates,
    class: super::UsagePriceClass,
) -> Option<TokenRateSet> {
    use super::UsagePriceClass;
    let rates = match class {
        UsagePriceClass::Standard => rates.standard,
        UsagePriceClass::Flex => rates.flex,
        UsagePriceClass::Priority => rates.priority,
        UsagePriceClass::Ultrafast => rates.ultrafast,
        UsagePriceClass::Unknown => return None,
    };
    (!rates.is_empty()).then_some(rates)
}

#[cfg(test)]
mod resolver_tests {
    use super::*;

    #[test]
    fn per_event_pricing_does_not_hash_the_context() {
        let catalog = PricingCatalog::empty();
        let context = PricingContext {
            global_manual_prices: BTreeMap::from([(
                "synthetic".into(),
                TokenPrice {
                    input: 1_000_000,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let resolver = CatalogPriceResolver::new(&catalog, &context);
        let usage =
            ApiEquivalentUsage::from_reported_tokens(Some(4), None, None, None, None, Some(4));
        let (total, _) =
            resolver.estimate_breakdown("source", "synthetic", Some("synthetic"), usage);
        let (estimate, source) =
            resolver.estimate_with_source("source", "synthetic", Some("synthetic"), usage);
        assert_eq!(total.micro_usd, 4);
        assert_eq!(estimate, total);
        assert_eq!(source, PriceSource::Manual);
        assert!(resolver.revision.get().is_none());

        let revision = context.revision_key(&catalog);
        assert_eq!(resolver.revision_key(), revision);
        assert_eq!(resolver.revision.get(), Some(&revision));
    }
}
