use super::{ApiEquivalentSummary, UsageContextBand, sql_count_u64, sql_optional_u64};
use serde::{Deserialize, Serialize};

mod estimate;
mod image;

pub use image::{ImagePriceComponent, ImagePriceKind, image_price_components};

pub use estimate::{
    CatalogPriceResolver, normalize_model_price_keys, normalize_model_price_overrides,
    validate_model_price_overrides,
};

/// Itemized parts of an API-price estimate, never separate billed charges.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiEquivalentBreakdown {
    pub input: Option<ApiEquivalentSummary>,
    pub uncached_input: Option<ApiEquivalentSummary>,
    pub cache_read: Option<ApiEquivalentSummary>,
    pub cache_write: Option<ApiEquivalentSummary>,
    pub output: Option<ApiEquivalentSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<image::ImageEquivalentBreakdown>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiModelPriceOverride {
    pub input_micro_usd_per_million: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_5m_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_30m_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_12h_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_micro_usd_per_million: Option<u64>,
    pub output_micro_usd_per_million: u64,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::TokenRateSet::is_empty_ref"
    )]
    pub flex: crate::pricing::TokenRateSet,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::TokenRateSet::is_empty_ref"
    )]
    pub priority: crate::pricing::TokenRateSet,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::TokenRateSet::is_empty_ref"
    )]
    pub ultrafast: crate::pricing::TokenRateSet,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::LongContextRates::is_empty_ref"
    )]
    pub above_100k: crate::pricing::LongContextRates,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::LongContextRates::is_empty_ref"
    )]
    pub above_128k: crate::pricing::LongContextRates,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::LongContextRates::is_empty_ref"
    )]
    pub above_200k: crate::pricing::LongContextRates,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::LongContextRates::is_empty_ref"
    )]
    pub above_272k: crate::pricing::LongContextRates,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::LongContextRates::is_empty_ref"
    )]
    pub above_512k: crate::pricing::LongContextRates,
}

macro_rules! define_usage_price_classes {
    ($($(#[$attr:meta])* $class:ident => $label:literal $(, $alias:literal)*;)+) => {
        /// Which published token schedule applies to a usage group.
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub enum UsagePriceClass {
            $($(#[$attr])* $class,)+
            /// An explicit observed tier without a supported price schedule.
            Unknown,
        }

        impl UsagePriceClass {
            fn classify_observed(tier: Option<&str>) -> (Self, &str) {
                let tier = tier.unwrap_or_default().trim();
                $(
                    if tier.eq_ignore_ascii_case($label) $(|| tier.eq_ignore_ascii_case($alias))* {
                        return (Self::$class, tier);
                    }
                )+
                (Self::Unknown, tier)
            }

            pub fn from_label(price_class_label: &str) -> Self {
                match price_class_label {
                    "" => Self::default(), // Legacy empty rollup key.
                    $($label => Self::$class,)+
                    _ => Self::Unknown,
                }
            }

            pub const fn as_label(self) -> &'static str {
                match self {
                    $(Self::$class => $label,)+
                    Self::Unknown => "unknown",
                }
            }
        }

        /// Allows archive statements to embed the price class with `concat!`.
        #[macro_export]
        macro_rules! usage_price_class_sql {
            () => {
                concat!(
                    "CASE lower(trim(COALESCE(applied_service_tier, ''))) ",
                    $(
                        "WHEN '", $label, "' THEN '", $label, "' ",
                        $("WHEN '", $alias, "' THEN '", $label, "' ",)*
                    )+
                    "ELSE lower(trim(applied_service_tier)) END"
                )
            };
        }
    };
}

// Canonical rollup labels followed by aliases accepted from observed usage.
define_usage_price_classes! {
    #[default]
    Standard => "standard", "", "default";
    Flex => "flex";
    Priority => "priority", "fast";
    Ultrafast => "ultrafast";
}

impl UsagePriceClass {
    /// Preserve a new provider tier in archive keys instead of collapsing all
    /// unknown names together. The estimator can still classify it as unknown.
    pub fn observed_label(observed_tier: Option<&str>) -> String {
        let (class, tier) = Self::classify_observed(observed_tier);
        if class == Self::Unknown {
            tier.to_ascii_lowercase()
        } else {
            class.as_label().to_string()
        }
    }

    pub fn from_observed(observed_tier: Option<&str>) -> Self {
        Self::classify_observed(observed_tier).0
    }
}

/// SQL expression for [`UsagePriceClass`], shared by desktop and server aggregates.
pub const USAGE_PRICE_CLASS_SQL: &str = usage_price_class_sql!();

/// Token measurements required to estimate an API-equivalent value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ApiEquivalentUsage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_5m_tokens: Option<u64>,
    pub cache_write_1h_tokens: Option<u64>,
    pub cache_write_30m_tokens: Option<u64>,
    pub cache_write_12h_tokens: Option<u64>,
    pub unknown_cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub price_class: UsagePriceClass,
    pub context_band: UsageContextBand,
}

macro_rules! define_cache_write_ttl_buckets {
    ($short:literal, $long:literal, $short_response:literal, $long_response:literal) => {
        /// Split a reported write into the four supported windows and unknown.
        /// Only the selected bucket carries an absent measurement.
        pub fn split_reported_cache_write_tokens(
            ttl: Option<&str>,
            tokens: Option<u64>,
        ) -> [Option<u64>; 5] {
            let mut values = [Some(0); 5];
            let index = [$short, $long, $short_response, $long_response]
                .iter()
                .position(|name| Some(*name) == ttl)
                .unwrap_or(4);
            values[index] = tokens;
            values
        }

        // Keep the legacy SQL offsets; Responses buckets follow the sample counts.
        macro_rules! cache_write_ttl_bucket_sums_sql {
            ($prefix:literal, $suffix:literal) => {
                concat!(
                    $prefix,
                    "SUM(CASE WHEN cache_write_ttl = '",
                    $short,
                    "' THEN cache_write_input_tokens ELSE 0 END)",
                    $suffix,
                    ", ",
                    $prefix,
                    "SUM(CASE WHEN cache_write_ttl = '",
                    $long,
                    "' THEN cache_write_input_tokens ELSE 0 END)",
                    $suffix,
                    ", ",
                    $prefix,
                    "SUM(CASE WHEN cache_write_ttl IS NULL OR cache_write_ttl NOT IN ('",
                    $short,
                    "', '",
                    $long,
                    "', '",
                    $short_response,
                    "', '",
                    $long_response,
                    "') THEN cache_write_input_tokens ELSE 0 END)",
                    $suffix
                )
            };
        }

        macro_rules! response_write_sums_sql {
            ($prefix:literal, $suffix:literal) => {
                concat!(
                    $prefix,
                    "SUM(CASE WHEN cache_write_ttl = '",
                    $short_response,
                    "' THEN cache_write_input_tokens ELSE 0 END)",
                    $suffix,
                    ", ",
                    $prefix,
                    "SUM(CASE WHEN cache_write_ttl = '",
                    $long_response,
                    "' THEN cache_write_input_tokens ELSE 0 END)",
                    $suffix
                )
            };
        }
    };
}

define_cache_write_ttl_buckets!("5m", "1h", "30m", "12h");

macro_rules! api_equivalent_aggregate_sql {
    ($prefix:literal, $suffix:literal) => {
        api_equivalent_aggregate_sql!($prefix, $suffix;
            input_tokens, cached_input_tokens, cache_write_input_tokens;
            output_tokens, total_tokens
        )
    };
    ($prefix:literal, $suffix:literal; $($before:ident),+; $($after:ident),+) => {
        concat!(
            $($prefix, "SUM(", stringify!($before), ")", $suffix, ", ",)+
            cache_write_ttl_bucket_sums_sql!($prefix, $suffix),
            $(", ", $prefix, "SUM(", stringify!($after), ")", $suffix,)+
            $(", COUNT(", stringify!($before), ")",)+
            $(", COUNT(", stringify!($after), ")",)+
            ", ", response_write_sums_sql!($prefix, $suffix)
        )
    };
}

/// Live SQL aggregate used by Desktop telemetry.
/// Column order is part of the contract: input, cached input, total cache
/// write, then the 5-minute, 1-hour, and unknown write buckets, then output,
/// total, sample counts, and the 30-minute and 12-hour buckets added in v49.
pub const API_EQUIVALENT_AGGREGATE_SQL: &str = api_equivalent_aggregate_sql!("", "");

/// Same projection for non-null rollup columns; missing measurements retain a zero count.
pub const API_EQUIVALENT_ARCHIVE_AGGREGATE_SQL: &str =
    api_equivalent_aggregate_sql!("COALESCE(", ", 0)");

/// Offsets inside [`API_EQUIVALENT_AGGREGATE_SQL`].
/// Priced reads skip the combined cache-write sum at offset 2 and use
/// the four duration buckets and the unsplit remainder instead.
pub const PRICED_AGGREGATE_INPUT_TOKENS: usize = 0;
pub const PRICED_AGGREGATE_CACHED_INPUT_TOKENS: usize = 1;
pub const PRICED_AGGREGATE_CACHE_WRITE_5M_TOKENS: usize = 3;
pub const PRICED_AGGREGATE_CACHE_WRITE_1H_TOKENS: usize = 4;
pub const PRICED_AGGREGATE_UNKNOWN_CACHE_WRITE_TOKENS: usize = 5;
pub const PRICED_AGGREGATE_OUTPUT_TOKENS: usize = 6;
pub const PRICED_AGGREGATE_TOTAL_TOKENS: usize = 7;
pub const PRICED_AGGREGATE_INPUT_SAMPLES: usize = 8;
pub const PRICED_AGGREGATE_CACHED_SAMPLES: usize = 9;
pub const PRICED_AGGREGATE_CACHE_WRITE_SAMPLES: usize = 10;
pub const PRICED_AGGREGATE_OUTPUT_SAMPLES: usize = 11;
pub const PRICED_AGGREGATE_TOTAL_SAMPLES: usize = 12;
pub const PRICED_AGGREGATE_CACHE_WRITE_30M_TOKENS: usize = 13;
pub const PRICED_AGGREGATE_CACHE_WRITE_12H_TOKENS: usize = 14;
pub const PRICED_AGGREGATE_WIDTH: usize = PRICED_AGGREGATE_CACHE_WRITE_12H_TOKENS + 1;

/// Converted SQL sums plus the sample counts that prove each bucket was observed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ObservedUsageSums {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_5m_tokens: Option<u64>,
    pub cache_write_1h_tokens: Option<u64>,
    pub cache_write_30m_tokens: Option<u64>,
    pub cache_write_12h_tokens: Option<u64>,
    pub unknown_cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub input_samples: u64,
    pub cached_samples: u64,
    pub cache_write_samples: u64,
    pub output_samples: u64,
    pub total_samples: u64,
    pub gate_measured_buckets: bool,
}

impl ObservedUsageSums {
    /// Read one live [`API_EQUIVALENT_AGGREGATE_SQL`] group.
    /// `token(offset)` may be NULL. `sample(offset)` is a SQL count. NULL and
    /// negative token sums stay unmeasured. A negative count becomes zero.
    /// Duration-specific prices use the disjoint buckets, never their total.
    pub fn from_priced_aggregate<E>(
        token: impl FnMut(usize) -> Result<Option<i64>, E>,
        sample: impl FnMut(usize) -> Result<i64, E>,
    ) -> Result<Self, E> {
        Self::from_aggregate(token, sample, true)
    }

    /// Read a historical candidate rollup.
    /// Older rows can lack output and total sample counts. Leaving
    /// `gate_measured_buckets` false preserves their sums.
    pub fn from_rollup_aggregate<E>(
        token: impl FnMut(usize) -> Result<Option<i64>, E>,
        sample: impl FnMut(usize) -> Result<i64, E>,
    ) -> Result<Self, E> {
        Self::from_aggregate(token, sample, false)
    }

    fn from_aggregate<E>(
        mut token: impl FnMut(usize) -> Result<Option<i64>, E>,
        mut sample: impl FnMut(usize) -> Result<i64, E>,
        gate_measured_buckets: bool,
    ) -> Result<Self, E> {
        let output_samples = if gate_measured_buckets {
            sql_count_u64(sample(PRICED_AGGREGATE_OUTPUT_SAMPLES)?)
        } else {
            0
        };
        let total_samples = if gate_measured_buckets {
            sql_count_u64(sample(PRICED_AGGREGATE_TOTAL_SAMPLES)?)
        } else {
            0
        };
        Ok(Self {
            input_tokens: sql_optional_u64(token(PRICED_AGGREGATE_INPUT_TOKENS)?),
            cached_input_tokens: sql_optional_u64(token(PRICED_AGGREGATE_CACHED_INPUT_TOKENS)?),
            cache_write_5m_tokens: sql_optional_u64(token(PRICED_AGGREGATE_CACHE_WRITE_5M_TOKENS)?),
            cache_write_1h_tokens: sql_optional_u64(token(PRICED_AGGREGATE_CACHE_WRITE_1H_TOKENS)?),
            cache_write_30m_tokens: sql_optional_u64(token(
                PRICED_AGGREGATE_CACHE_WRITE_30M_TOKENS,
            )?),
            cache_write_12h_tokens: sql_optional_u64(token(
                PRICED_AGGREGATE_CACHE_WRITE_12H_TOKENS,
            )?),
            unknown_cache_write_tokens: sql_optional_u64(token(
                PRICED_AGGREGATE_UNKNOWN_CACHE_WRITE_TOKENS,
            )?),
            output_tokens: sql_optional_u64(token(PRICED_AGGREGATE_OUTPUT_TOKENS)?),
            total_tokens: sql_optional_u64(token(PRICED_AGGREGATE_TOTAL_TOKENS)?),
            input_samples: sql_count_u64(sample(PRICED_AGGREGATE_INPUT_SAMPLES)?),
            cached_samples: sql_count_u64(sample(PRICED_AGGREGATE_CACHED_SAMPLES)?),
            cache_write_samples: sql_count_u64(sample(PRICED_AGGREGATE_CACHE_WRITE_SAMPLES)?),
            output_samples,
            total_samples,
            gate_measured_buckets,
        })
    }
}

impl ApiEquivalentUsage {
    /// Apply the sample gates shared by desktop and server usage reads.
    /// Cached input counts only when every input sample reported it. A cache
    /// write with a missing split becomes zero. Live aggregates set
    /// `gate_measured_buckets` because they counted input, output, and total.
    /// Pool payback preserves historical sums even when the counts are absent.
    pub fn from_observed_sums(sums: ObservedUsageSums) -> Self {
        let measured_tokens = |samples: u64, tokens: Option<u64>| {
            if sums.gate_measured_buckets {
                (samples > 0).then_some(tokens).flatten()
            } else {
                tokens
            }
        };
        let cache_writes = sums.cache_write_samples > 0;
        let cache_write_tokens =
            |tokens: Option<u64>| cache_writes.then(|| tokens.unwrap_or_default());
        Self {
            input_tokens: measured_tokens(sums.input_samples, sums.input_tokens),
            cached_input_tokens: (sums.input_samples > 0
                && sums.cached_samples == sums.input_samples)
                .then_some(sums.cached_input_tokens)
                .flatten(),
            cache_write_5m_tokens: cache_write_tokens(sums.cache_write_5m_tokens),
            cache_write_1h_tokens: cache_write_tokens(sums.cache_write_1h_tokens),
            cache_write_30m_tokens: cache_write_tokens(sums.cache_write_30m_tokens),
            cache_write_12h_tokens: cache_write_tokens(sums.cache_write_12h_tokens),
            unknown_cache_write_tokens: cache_write_tokens(sums.unknown_cache_write_tokens),
            output_tokens: measured_tokens(sums.output_samples, sums.output_tokens),
            total_tokens: measured_tokens(sums.total_samples, sums.total_tokens),
            price_class: UsagePriceClass::Standard,
            context_band: UsageContextBand::Base,
        }
    }

    /// Split one reported cache write into the priced windows.
    /// Unrecognized, missing and mixed windows stay in the unsplit bucket.
    pub fn from_reported_tokens(
        input_tokens: Option<u64>,
        cached_input_tokens: Option<u64>,
        cache_write_input_tokens: Option<u64>,
        cache_write_ttl: Option<&str>,
        output_tokens: Option<u64>,
        total_tokens: Option<u64>,
    ) -> Self {
        let [
            cache_write_5m_tokens,
            cache_write_1h_tokens,
            cache_write_30m_tokens,
            cache_write_12h_tokens,
            unknown_cache_write_tokens,
        ] = split_reported_cache_write_tokens(cache_write_ttl, cache_write_input_tokens);
        Self {
            input_tokens,
            cached_input_tokens,
            cache_write_5m_tokens,
            cache_write_1h_tokens,
            cache_write_30m_tokens,
            cache_write_12h_tokens,
            unknown_cache_write_tokens,
            output_tokens,
            total_tokens,
            price_class: UsagePriceClass::Standard,
            context_band: UsageContextBand::Base,
        }
    }

    /// Selects the schedule for one observed request.
    /// The band comes from that request's input count, never from a later sum.
    pub fn with_observed_rates(
        mut self,
        applied_service_tier: Option<&str>,
        input_tokens: Option<u64>,
    ) -> Self {
        self.price_class = UsagePriceClass::from_observed(applied_service_tier);
        self.context_band = UsageContextBand::from_input_tokens(input_tokens);
        self
    }

    /// Selects the schedule for one aggregate group that was already split.
    pub fn with_aggregate_rates(mut self, price_class: &str, context_band: &str) -> Self {
        self.price_class = UsagePriceClass::from_label(price_class);
        self.context_band = UsageContextBand::from_label(context_band);
        self
    }
}

#[cfg(test)]
mod pricing_tests;

#[cfg(test)]
mod usage_sql_tests;
