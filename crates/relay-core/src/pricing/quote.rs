use super::context_band::{CONTEXT_BAND_COUNT, UsageContextBand};
use super::{CatalogStatus, MAX_MODEL_PRICE_MICRO_USD_PER_MILLION, PricingCatalog};
use crate::{WireApi, usage::UsagePriceClass};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TokenRateSet {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_5m: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_30m: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_12h: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

impl TokenRateSet {
    pub const EMPTY: Self = Self {
        input: None,
        cache_read: None,
        cache_write_5m: None,
        cache_write_1h: None,
        cache_write_30m: None,
        cache_write_12h: None,
        cache_write: None,
        output: None,
    };

    pub const fn is_empty(self) -> bool {
        self.input.is_none()
            && self.cache_read.is_none()
            && self.cache_write_5m.is_none()
            && self.cache_write_1h.is_none()
            && self.cache_write_30m.is_none()
            && self.cache_write_12h.is_none()
            && self.cache_write.is_none()
            && self.output.is_none()
    }

    pub fn is_empty_ref(rate_set: &Self) -> bool {
        rate_set.is_empty()
    }

    pub const fn is_valid(self) -> bool {
        option_is_valid(self.input)
            && option_is_valid(self.cache_read)
            && option_is_valid(self.cache_write_5m)
            && option_is_valid(self.cache_write_1h)
            && option_is_valid(self.cache_write_30m)
            && option_is_valid(self.cache_write_12h)
            && option_is_valid(self.cache_write)
            && option_is_valid(self.output)
    }

    pub const fn overlay(self, above: Self) -> Self {
        Self {
            input: or_rate(above.input, self.input),
            cache_read: or_rate(above.cache_read, self.cache_read),
            cache_write_5m: or_rate(above.cache_write_5m, self.cache_write_5m),
            cache_write_1h: or_rate(above.cache_write_1h, self.cache_write_1h),
            cache_write_30m: or_rate(above.cache_write_30m, self.cache_write_30m),
            cache_write_12h: or_rate(above.cache_write_12h, self.cache_write_12h),
            cache_write: or_rate(above.cache_write, self.cache_write),
            output: or_rate(above.output, self.output),
        }
    }

    const fn clear_messages_cache_writes(self) -> Self {
        Self {
            cache_write_5m: None,
            cache_write_1h: None,
            ..self
        }
    }

    pub(crate) fn write_windows_mut(
        &mut self,
        wire: WireApi,
    ) -> Option<[(&'static str, &mut Option<u64>); 2]> {
        let (short, long) = match wire {
            WireApi::Responses => (&mut self.cache_write_30m, &mut self.cache_write_12h),
            WireApi::Messages => (&mut self.cache_write_5m, &mut self.cache_write_1h),
            _ => return None,
        };
        Some([("short", short), ("long", long)])
    }

    /// Protocol-specific catalog terms. An untimed write price never supplies
    /// a missing window, and a published zero is distinct from a missing rate.
    pub fn write_windows(mut self, wire: WireApi) -> Option<[(&'static str, Option<u64>); 2]> {
        Some(
            self.write_windows_mut(wire)?
                .map(|(key, rate)| (key, *rate)),
        )
    }

    pub fn components_mut(&mut self) -> [&mut Option<u64>; 8] {
        [
            &mut self.input,
            &mut self.output,
            &mut self.cache_read,
            &mut self.cache_write,
            &mut self.cache_write_5m,
            &mut self.cache_write_1h,
            &mut self.cache_write_30m,
            &mut self.cache_write_12h,
        ]
    }

    pub fn components(mut self) -> [Option<u64>; 8] {
        self.components_mut().map(|value| *value)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LongContextRates {
    /// False is the original strict `>` convention. An inclusive schedule
    /// also applies to an input exactly equal to the named threshold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inclusive: bool,
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub standard: TokenRateSet,
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub flex: TokenRateSet,
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub priority: TokenRateSet,
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub ultrafast: TokenRateSet,
}

impl LongContextRates {
    pub const EMPTY: Self = Self {
        inclusive: false,
        standard: TokenRateSet::EMPTY,
        flex: TokenRateSet::EMPTY,
        priority: TokenRateSet::EMPTY,
        ultrafast: TokenRateSet::EMPTY,
    };

    pub const fn is_empty(self) -> bool {
        self.standard.is_empty()
            && self.flex.is_empty()
            && self.priority.is_empty()
            && self.ultrafast.is_empty()
    }

    pub fn is_empty_ref(context_rates: &Self) -> bool {
        context_rates.is_empty()
    }

    pub const fn is_valid(self) -> bool {
        (!self.inclusive || !self.is_empty())
            && self.standard.is_valid()
            && self.flex.is_valid()
            && self.priority.is_valid()
            && self.ultrafast.is_valid()
    }

    pub fn rates_for(&self, class: UsagePriceClass) -> TokenRateSet {
        match class {
            UsagePriceClass::Standard => self.standard,
            UsagePriceClass::Flex => self.flex,
            UsagePriceClass::Priority => self.priority,
            UsagePriceClass::Ultrafast => self.ultrafast,
            UsagePriceClass::Unknown => TokenRateSet::EMPTY,
        }
    }

    const fn clear_messages_cache_writes(self) -> Self {
        let cleared = Self {
            inclusive: self.inclusive,
            standard: self.standard.clear_messages_cache_writes(),
            flex: self.flex.clear_messages_cache_writes(),
            priority: self.priority.clear_messages_cache_writes(),
            ultrafast: self.ultrafast.clear_messages_cache_writes(),
        };
        if cleared.is_empty() {
            Self::EMPTY
        } else {
            cleared
        }
    }

    const fn after(&self, band: UsageContextBand) -> u64 {
        band.threshold() - self.inclusive as u64
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenPrice {
    pub input: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_5m: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_30m: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_12h: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
    pub output: u64,
    /// Published Flex components. Within a published schedule missing
    /// components stay unknown.
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub flex: TokenRateSet,
    /// Published Fast components, using the upstream `priority` name.
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub priority: TokenRateSet,
    #[serde(default, skip_serializing_if = "TokenRateSet::is_empty_ref")]
    pub ultrafast: TokenRateSet,
    #[serde(default, skip_serializing_if = "LongContextRates::is_empty_ref")]
    pub above_100k: LongContextRates,
    #[serde(default, skip_serializing_if = "LongContextRates::is_empty_ref")]
    pub above_128k: LongContextRates,
    #[serde(default, skip_serializing_if = "LongContextRates::is_empty_ref")]
    pub above_200k: LongContextRates,
    #[serde(default, skip_serializing_if = "LongContextRates::is_empty_ref")]
    pub above_272k: LongContextRates,
    #[serde(default, skip_serializing_if = "LongContextRates::is_empty_ref")]
    pub above_512k: LongContextRates,
}

impl TokenPrice {
    pub(crate) const fn standard_rates(&self) -> TokenRateSet {
        TokenRateSet {
            input: Some(self.input),
            cache_read: self.cache_read,
            cache_write_5m: self.cache_write_5m,
            cache_write_1h: self.cache_write_1h,
            cache_write_30m: self.cache_write_30m,
            cache_write_12h: self.cache_write_12h,
            cache_write: self.cache_write,
            output: Some(self.output),
        }
    }

    /// Price thresholds, in ascending order. They are independent of a model's
    /// maximum context window and are applied to each request's input tokens.
    pub const fn context_rates(self) -> [(u64, LongContextRates); CONTEXT_BAND_COUNT] {
        let schedules = self.context_schedules();
        let mut rates = [(0, LongContextRates::EMPTY); CONTEXT_BAND_COUNT];
        let mut index = 0;
        while index < rates.len() {
            let (band, schedule) = schedules[rates.len() - index - 1];
            rates[index] = (schedule.after(band), *schedule);
            index += 1;
        }
        rates
    }

    /// The highest published threshold overlays the same tier's base rates.
    /// Missing rates stay unknown, including when no price exists for a tier.
    pub fn rates_for(&self, class: UsagePriceClass, band: UsageContextBand) -> TokenRateSet {
        let base = match class {
            UsagePriceClass::Standard => self.standard_rates(),
            UsagePriceClass::Flex => self.flex,
            UsagePriceClass::Priority => self.priority,
            UsagePriceClass::Ultrafast => self.ultrafast,
            UsagePriceClass::Unknown => return TokenRateSet::EMPTY,
        };
        self.context_schedules()
            .into_iter()
            .filter(|(candidate, rates)| rates.after(*candidate) <= band.threshold())
            .map(|(_, rates)| rates.rates_for(class))
            .find(|rates| !rates.is_empty())
            .map_or(base, |above| base.overlay(above))
    }

    pub const fn is_valid(self) -> bool {
        if !(self.standard_rates().is_valid()
            && self.flex.is_valid()
            && self.priority.is_valid()
            && self.ultrafast.is_valid())
        {
            return false;
        }
        let schedules = self.context_schedules();
        let mut index = 0;
        while index < schedules.len() {
            if !schedules[index].1.is_valid() {
                return false;
            }
            index += 1;
        }
        true
    }

    /// Messages-only settings must not erase a provider's generic write tariff.
    pub const fn clear_messages_cache_writes(mut self) -> Self {
        self.cache_write_5m = None;
        self.cache_write_1h = None;
        let schedules = self.extra_schedules_mut();
        let mut index = 0;
        while index < schedules.tiers.len() {
            let rates = &mut *schedules.tiers[index].1;
            *rates = rates.clear_messages_cache_writes();
            index += 1;
        }
        let mut index = 0;
        while index < schedules.contexts.len() {
            let rates = &mut *schedules.contexts[index].rates;
            *rates = rates.clear_messages_cache_writes();
            index += 1;
        }
        self
    }
}

const fn option_is_valid(rate_value: Option<u64>) -> bool {
    match rate_value {
        Some(rate_value) => rate_value <= MAX_MODEL_PRICE_MICRO_USD_PER_MILLION,
        None => true,
    }
}

const fn or_rate(preferred_rate: Option<u64>, fallback_rate: Option<u64>) -> Option<u64> {
    match preferred_rate {
        Some(rate_value) => Some(rate_value),
        None => fallback_rate,
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageModelPrice {
    pub input_micro_usd_per_image: Option<u64>,
    pub output_micro_usd_per_image: Option<u64>,
    /// Token rates, including image-token rates, are microUSD per million.
    pub input_micro_usd_per_image_token: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_micro_usd_per_image_token: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_image_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_text_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_text_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_text_micro_usd_per_million: Option<u64>,
}

/// A request-level image quote. Image operations are intentionally kept out
/// of [`TokenPrice`]: a price per generated image is not a price per token.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRequestPrice {
    pub operation: String,
    pub quality: String,
    pub size: String,
    pub micro_usd: u64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PriceSource {
    Provider,
    LiteLlmExact,
    LiteLlmCanonical,
    Manual,
    #[default]
    Unpriced,
}

impl PriceSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::LiteLlmExact => "liteLlmExact",
            Self::LiteLlmCanonical => "liteLlmCanonical",
            Self::Manual => "manual",
            Self::Unpriced => "unpriced",
        }
    }
}

/// Provenance for an aggregate. A page can contain rows resolved from more
/// than one source, so `Mixed` is explicit instead of selecting an arbitrary
/// row's provenance.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PricingSourceSummary {
    Provider,
    LiteLlmExact,
    LiteLlmCanonical,
    Manual,
    Mixed,
    #[default]
    Unpriced,
}

impl PricingSourceSummary {
    pub fn observe(&mut self, source: PriceSource) {
        let observed = match source {
            PriceSource::Provider => Self::Provider,
            PriceSource::LiteLlmExact => Self::LiteLlmExact,
            PriceSource::LiteLlmCanonical => Self::LiteLlmCanonical,
            PriceSource::Manual => Self::Manual,
            PriceSource::Unpriced => return,
        };
        match *self {
            Self::Unpriced => *self = observed,
            current if current != observed => *self = Self::Mixed,
            _ => {}
        }
    }

    pub fn from_sources<I>(sources: I) -> Self
    where
        I: IntoIterator<Item = PriceSource>,
    {
        let mut summary = Self::default();
        for source in sources {
            summary.observe(source);
            if summary == Self::Mixed {
                break;
            }
        }
        summary
    }
}

/// Display metadata for the quote's source and freshness.
/// Provider expense and customer charges are accounted for separately.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_fetched_at_ms: Option<u64>,
    #[serde(default)]
    pub catalog_stale: bool,
    /// Loader state is separate from `catalog_stale`: an old immutable
    /// snapshot can remain usable while a refresh is in flight or has failed.
    #[serde(default)]
    pub catalog_status: CatalogStatus,
    #[serde(default)]
    pub price_source: PricingSourceSummary,
    #[serde(default)]
    pub unpriced_tokens: u64,
}

impl PricingMetadata {
    pub fn for_catalog(
        catalog: &PricingCatalog,
        source: PricingSourceSummary,
        unpriced_tokens: u64,
    ) -> Self {
        let catalog_status = if catalog.stale {
            CatalogStatus::Stale
        } else if catalog.revision.is_some() {
            CatalogStatus::Current
        } else {
            CatalogStatus::Unloaded
        };
        Self::for_catalog_with_status(catalog, catalog_status, source, unpriced_tokens)
    }

    pub fn for_catalog_with_status(
        catalog: &PricingCatalog,
        status: CatalogStatus,
        source: PricingSourceSummary,
        unpriced_tokens: u64,
    ) -> Self {
        Self {
            catalog_revision: catalog.revision.clone(),
            catalog_fetched_at_ms: catalog.fetched_at_ms,
            catalog_stale: catalog.stale,
            catalog_status: status,
            price_source: source,
            unpriced_tokens,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPrice {
    pub quote: Option<TokenPrice>,
    pub source: PriceSource,
    pub catalog_revision: Option<String>,
    pub catalog_fetched_at_ms: Option<u64>,
    pub stale: bool,
}

impl ResolvedPrice {
    pub(super) fn unpriced(metadata: (Option<String>, Option<u64>, bool)) -> Self {
        Self {
            quote: None,
            source: PriceSource::Unpriced,
            catalog_revision: metadata.0,
            catalog_fetched_at_ms: metadata.1,
            stale: metadata.2,
        }
    }
}

/// Provider/manual evidence attached to one source and model.  The two
/// values are deliberately kept separate so a stale provider record cannot
/// silently replace an operator override (or vice versa).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceEvidence {
    pub provider: Option<TokenPrice>,
    pub manual: Option<TokenPrice>,
}

/// Explicit pricing identity for a compatible API source.  `pricing_provider`
/// is the LiteLLM provider namespace (for example `openrouter`), while
/// `official_provider_family` is an opt-in canonical fallback (for example
/// `openai`).  Neither value is inferred from a display name or URL.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePricingMetadata {
    pub pricing_provider: Option<String>,
    pub official_provider_family: Option<String>,
    /// Models for which this source has a confirmed Anthropic-style Messages
    /// route. Cache creation prices are stripped for every other source/model
    /// combination, including manual and LiteLLM fallback prices.
    #[serde(default)]
    pub cache_write_models: BTreeSet<String>,
}
