use super::{LongContextRates, TokenPrice, TokenRateSet};
use crate::ApiModelPriceOverride;

pub(crate) struct ContextScheduleMut<'a> {
    pub band: UsageContextBand,
    pub json_field: &'static str,
    pub rates: &'a mut LongContextRates,
}

pub(crate) struct ExtraSchedulesMut<'a> {
    pub tiers: [(&'static str, &'a mut TokenRateSet); 3],
    pub contexts: [ContextScheduleMut<'a>; CONTEXT_BAND_COUNT],
}

impl ExtraSchedulesMut<'_> {
    /// Provider thresholds may name the last short input or the first long
    /// one. Only accept a boundary expressible by the retained usage keys.
    pub(crate) fn set_standard_after(&mut self, after: u64, rates: TokenRateSet) -> Option<()> {
        let schedule = self.contexts.iter_mut().find(|s| {
            let threshold = s.band.threshold();
            after == threshold || after == threshold - 1
        })?;
        if !schedule.rates.is_empty() {
            return None;
        }
        schedule.rates.inclusive = after != schedule.band.threshold();
        schedule.rates.standard = rates;
        Some(())
    }
}

macro_rules! impl_extra_schedules_mut {
    ($price:ty; $($band:ident, $field:ident, $json_field:literal;)+) => {
        impl $price {
            pub(crate) const fn extra_schedules_mut(&mut self) -> ExtraSchedulesMut<'_> {
                ExtraSchedulesMut {
                    tiers: [
                        ("flex", &mut self.flex),
                        ("priority", &mut self.priority),
                        ("ultrafast", &mut self.ultrafast),
                    ],
                    contexts: [$(ContextScheduleMut {
                        band: UsageContextBand::$band,
                        json_field: $json_field,
                        rates: &mut self.$field,
                    },)+],
                }
            }
        }
    };
}

macro_rules! define_context_bands {
    ($($band:ident, $exact:ident => $threshold:literal, $field:ident, $json_field:literal;)+) => {
        /// Input size of one request, not the summed size of a usage group.
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub enum UsageContextBand {
            #[default]
            Base,
            $($band, $exact,)+
        }

        impl UsageContextBand {
            pub const fn threshold(self) -> u64 {
                match self {
                    Self::Base => 0,
                    $(Self::$band => $threshold, Self::$exact => $threshold - 1,)+
                }
            }

            pub fn from_input_tokens(input_tokens: Option<u64>) -> Self {
                match input_tokens.unwrap_or_default() {
                    $(tokens if tokens > $threshold => Self::$band,
                      $threshold => Self::$exact,)+
                    _ => Self::Base,
                }
            }

            pub fn from_label(label: &str) -> Self {
                match label {
                    $(stringify!($field) => Self::$band,
                      concat!("at_", stringify!($threshold)) => Self::$exact,)+
                    _ => Self::Base,
                }
            }

            pub const fn as_label(self) -> &'static str {
                match self {
                    Self::Base => "base",
                    $(Self::$band => stringify!($field),
                      Self::$exact => concat!("at_", stringify!($threshold)),)+
                }
            }

            /// Before exact-boundary buckets, an input equal to the limit
            /// belonged to the previous band. Never infer it from a group sum.
            pub fn legacy(self) -> Self {
                match self {
                    $(Self::$exact => Self::from_input_tokens(Some($threshold - 1)),)+
                    _ => self,
                }
            }
        }

        pub(super) const CONTEXT_BAND_COUNT: usize = [$(UsageContextBand::$band,)+].len();

        impl TokenPrice {
            /// Borrow published bands from highest threshold to lowest.
            pub(crate) const fn context_schedules(
                &self,
            ) -> [(UsageContextBand, &LongContextRates); CONTEXT_BAND_COUNT] {
                [$((UsageContextBand::$band, &self.$field),)+]
            }
        }

        impl_extra_schedules_mut!(TokenPrice; $($band, $field, $json_field;)+);
        impl_extra_schedules_mut!(ApiModelPriceOverride; $($band, $field, $json_field;)+);

        /// Allows archive statements to embed the usage band with `concat!`.
        #[macro_export]
        macro_rules! usage_context_band_sql {
            () => {
                concat!(
                    "CASE ",
                    $("WHEN COALESCE(input_tokens, 0) > ", stringify!($threshold),
                      " THEN '", stringify!($field), "' ",
                      "WHEN input_tokens = ", stringify!($threshold),
                      " THEN 'at_", stringify!($threshold), "' ",)+
                    "ELSE 'base' END"
                )
            };
        }
    };
}

// Largest first: Rust and SQL both take the first exceeded threshold.
define_context_bands! {
    Above512k, At512k => 512000, above_512k, "above512k";
    Above272k, At272k => 272000, above_272k, "above272k";
    Above200k, At200k => 200000, above_200k, "above200k";
    Above128k, At128k => 128000, above_128k, "above128k";
    Above100k, At100k => 100000, above_100k, "above100k";
}

/// SQL expression for [`UsageContextBand`]. NULL input stays in the base band.
pub const USAGE_CONTEXT_BAND_SQL: &str = usage_context_band_sql!();
