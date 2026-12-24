use super::{LongContextRates, TokenPrice, TokenRateSet};
use serde::{Serialize, Serializer};

/// Standard rates are inline; only published extra schedules take heap space.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CompactTokenPrice {
    input: u64,
    cache_read: Option<u64>,
    cache_write_5m: Option<u64>,
    cache_write_1h: Option<u64>,
    cache_write_30m: Option<u64>,
    cache_write_12h: Option<u64>,
    cache_write: Option<u64>,
    output: u64,
    schedule_mask: u32,
    inclusive_mask: u8,
    schedules: Box<[TokenRateSet]>,
}

impl From<TokenPrice> for CompactTokenPrice {
    fn from(mut quote: TokenPrice) -> Self {
        let mut schedule_mask = 0;
        let mut inclusive_mask = 0;
        for (index, (_, rates)) in quote.context_schedules().into_iter().enumerate() {
            if rates.inclusive {
                inclusive_mask |= 1 << index;
            }
        }
        let mut schedules = Vec::new();
        for (index, slot) in schedule_slots(&mut quote).enumerate() {
            if !slot.is_empty() {
                schedule_mask |= 1 << index;
                schedules.push(*slot);
            }
        }
        Self {
            input: quote.input,
            cache_read: quote.cache_read,
            cache_write_5m: quote.cache_write_5m,
            cache_write_1h: quote.cache_write_1h,
            cache_write_30m: quote.cache_write_30m,
            cache_write_12h: quote.cache_write_12h,
            cache_write: quote.cache_write,
            output: quote.output,
            schedule_mask,
            inclusive_mask,
            schedules: schedules.into_boxed_slice(),
        }
    }
}

impl CompactTokenPrice {
    pub(super) fn quote(&self) -> TokenPrice {
        let mut quote = TokenPrice {
            input: self.input,
            cache_read: self.cache_read,
            cache_write_5m: self.cache_write_5m,
            cache_write_1h: self.cache_write_1h,
            cache_write_30m: self.cache_write_30m,
            cache_write_12h: self.cache_write_12h,
            cache_write: self.cache_write,
            output: self.output,
            ..TokenPrice::default()
        };
        if self.schedule_mask != 0 {
            let mut schedules = self.schedules.iter().copied();
            for (index, slot) in schedule_slots(&mut quote).enumerate() {
                if self.schedule_mask & (1 << index) != 0 {
                    *slot = schedules
                        .next()
                        .expect("schedule mask matches stored rates");
                }
            }
            for (index, entry) in quote.extra_schedules_mut().contexts.into_iter().enumerate() {
                entry.rates.inclusive = self.inclusive_mask & (1 << index) != 0;
            }
        }
        quote
    }

    pub(super) fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(self.schedules.as_ref())
    }
}

impl Serialize for CompactTokenPrice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.quote().serialize(serializer)
    }
}

// Use one slot order for packing and expansion.
fn schedule_slots(quote: &mut TokenPrice) -> impl Iterator<Item = &mut TokenRateSet> {
    let schedules = quote.extra_schedules_mut();
    schedules.tiers.into_iter().map(|(_, rates)| rates).chain(
        schedules.contexts.into_iter().rev().flat_map(|schedule| {
            let LongContextRates {
                standard,
                flex,
                priority,
                ultrafast,
                ..
            } = schedule.rates;
            [standard, flex, priority, ultrafast]
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn standard_rates_need_no_schedule_allocation() {
        let quote = TokenPrice {
            input: 12,
            output: 34,
            ..TokenPrice::default()
        };
        let compact = CompactTokenPrice::from(quote);
        assert_eq!(compact.heap_bytes(), 0);
        assert_eq!(compact.quote(), quote);
    }

    #[test]
    fn sparse_schedules_preserve_known_zero_and_the_quote_json() {
        let quote = TokenPrice {
            output: 9,
            cache_read: Some(0),
            cache_write_1h: Some(4),
            cache_write_30m: Some(7),
            cache_write_12h: Some(8),
            priority: TokenRateSet {
                cache_write: Some(0),
                ..TokenRateSet::EMPTY
            },
            above_128k: LongContextRates {
                flex: TokenRateSet {
                    input: Some(3),
                    ..TokenRateSet::EMPTY
                },
                ..LongContextRates::EMPTY
            },
            above_512k: LongContextRates {
                ultrafast: TokenRateSet {
                    cache_write_5m: Some(6),
                    ..TokenRateSet::EMPTY
                },
                ..LongContextRates::EMPTY
            },
            ..TokenPrice::default()
        };
        let compact = CompactTokenPrice::from(quote);
        assert_eq!(compact.heap_bytes(), 3 * size_of::<TokenRateSet>());
        assert_eq!(compact.quote(), quote);
        assert_eq!(
            serde_json::to_value(&compact).unwrap(),
            json!({
                "input": 0,
                "cacheRead": 0,
                "cacheWrite1h": 4,
                "cacheWrite30m": 7,
                "cacheWrite12h": 8,
                "output": 9,
                "priority": { "cacheWrite": 0 },
                "above128k": { "flex": { "input": 3 } },
                "above512k": { "ultrafast": { "cacheWrite5m": 6 } }
            })
        );
    }

    #[test]
    fn all_modes_and_context_thresholds_round_trip() {
        let rate = |value| TokenRateSet {
            input: Some(value),
            cache_read: Some(value + 1),
            cache_write_5m: Some(value + 2),
            cache_write_1h: Some(value + 3),
            cache_write: Some(value + 4),
            output: Some(value + 5),
            cache_write_30m: Some(value + 6),
            cache_write_12h: Some(value + 7),
        };
        let context = |offset| LongContextRates {
            inclusive: offset == 200 || offset == 500,
            standard: rate(offset),
            flex: rate(offset + 10),
            priority: rate(offset + 20),
            ultrafast: rate(offset + 30),
        };
        let quote = TokenPrice {
            input: 1,
            cache_read: Some(2),
            cache_write_5m: Some(3),
            cache_write_1h: Some(4),
            cache_write_30m: Some(7),
            cache_write_12h: Some(8),
            cache_write: Some(5),
            output: 6,
            flex: rate(10),
            priority: rate(20),
            ultrafast: rate(30),
            above_100k: context(100),
            above_128k: context(200),
            above_200k: context(300),
            above_272k: context(400),
            above_512k: context(500),
        };
        let compact = CompactTokenPrice::from(quote);
        assert_eq!(compact.heap_bytes(), 23 * size_of::<TokenRateSet>());
        assert_eq!(compact.quote(), quote);
    }
}
