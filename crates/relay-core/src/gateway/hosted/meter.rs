use crate::protocol::token_counts::{cache_write, messages_total_input};
use serde_json::{Map, Value, json};

type Counts = [Option<i64>; 3];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HostedUsage {
    // Input includes cache reads and writes. Output already includes reasoning.
    pub(super) counts: Counts,
    pub(super) writes: CacheWrites,
    pub(super) reported_reads: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum CacheWrites {
    #[default]
    Unreported,
    None,
    Invalid,
    Observed {
        total: i64,
        lifetimes: Option<WriteLifetimes>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WriteLifetimes {
    short: (&'static str, i64),
    long: (&'static str, i64),
}

impl HostedUsage {
    pub(super) fn without_writes([input, reads, output]: Counts) -> Self {
        Self {
            // These native meters have always valued an omitted read as zero.
            // Do not turn that accounting convention into a measured miss.
            counts: [input, input.map(|_| reads.unwrap_or(0)), output],
            reported_reads: input.is_some() && reads.is_some(),
            ..Self::default()
        }
    }

    /// Diagnostics only. Includes verified reads alongside separate writes.
    pub fn measured_cache(&self) -> Option<(i64, i64)> {
        let [Some(input), Some(reads), Some(_)] = self.counts else {
            return None;
        };
        (self.reported_reads && input > 0 && (0..=input).contains(&reads)).then_some((input, reads))
    }

    /// Diagnostics must not turn the meter's omitted-write convention into zero.
    pub fn measured_writes(&self) -> Option<i64> {
        match self.writes {
            CacheWrites::None => Some(0),
            CacheWrites::Observed { total, .. } => Some(total),
            CacheWrites::Invalid | CacheWrites::Unreported => None,
        }
    }

    /// Writes are valued separately against the admitted tariff in Hosted.
    /// Do not pass their input through the ordinary three-counter meter.
    pub fn billable(self) -> Counts {
        match self.writes {
            CacheWrites::None | CacheWrites::Unreported => self.counts,
            _ => [None, None, self.counts[2]],
        }
    }

    /// Sent to settlement; a confirmed zero is not an omitted counter.
    pub fn cache_write_observation(self) -> Option<Value> {
        if self.writes == CacheWrites::None {
            return Some(json!({"state":"zero"}));
        }
        self.cache_write_evidence()
    }

    pub(super) fn cache_write_evidence(self) -> Option<Value> {
        let CacheWrites::Observed { total, lifetimes } = self.writes else {
            return (self.writes == CacheWrites::Invalid).then(|| json!({"state":"invalid"}));
        };
        let [input, cached, _] = self.counts;
        let ordinary = input.zip(cached).map(|(i, c)| i - c - total);
        let by_ttl = lifetimes
            .map(|v| json!({(v.short.0):v.short.1.to_string(),(v.long.0):v.long.1.to_string()}));
        Some(json!({
            "state":"unpriced",
            "input_tokens":input.map(|n| n.to_string()),
            "cached_tokens":cached.map(|n| n.to_string()),
            "ordinary_tokens":ordinary.map(|n| n.to_string()),
            "write_tokens":total.to_string(),
            "by_ttl":by_ttl,
        }))
    }
}

pub(super) fn counter(usage: &Map<String, Value>, field: &str) -> Option<Option<i64>> {
    counter_value(usage.get(field))
}

// Optional counters may be absent; malformed counters are not zero.
pub(super) fn counter_value(value: Option<&Value>) -> Option<Option<i64>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_i64().filter(|n| *n >= 0)?)),
    }
}

impl CacheWrites {
    fn parse(layout: &cache_write::Layout, usage: &Map<String, Value>) -> Self {
        Self::checked(layout, usage).unwrap_or(Self::Invalid)
    }

    fn checked(layout: &cache_write::Layout, usage: &Map<String, Value>) -> Option<Self> {
        let aggregate = counter(usage, layout.total_field)?;
        let (total, lifetimes) = match usage.get(layout.buckets_field).filter(|v| !v.is_null()) {
            None => match aggregate {
                Some(total) => (total, None),
                None => return Some(Self::Unreported),
            },
            Some(detail) => {
                let detail = detail.as_object()?;
                let (short, long) = (&layout.short, &layout.long);
                if detail
                    .keys()
                    .any(|key| key != short.field && key != long.field)
                {
                    return None;
                }
                let (s, l) = (
                    counter(detail, short.field)??,
                    counter(detail, long.field)??,
                );
                let total = s.checked_add(l)?;
                if aggregate.is_some_and(|n| n != total) {
                    return None;
                }
                (
                    total,
                    Some(WriteLifetimes {
                        short: (short.ttl, s),
                        long: (long.ttl, l),
                    }),
                )
            }
        };
        Some(if total == 0 {
            Self::None
        } else {
            Self::Observed { total, lifetimes }
        })
    }

    fn total(self) -> Option<i64> {
        match self {
            Self::Observed { total, .. } => Some(total),
            Self::None | Self::Unreported => Some(0),
            Self::Invalid => None,
        }
    }

    fn unknown_input(self, output: Option<i64>) -> HostedUsage {
        HostedUsage {
            counts: [None, None, output],
            writes: Self::Invalid,
            reported_reads: false,
        }
    }
}

pub fn response_usage(value: &Value) -> HostedUsage {
    let Some(usage) = value["usage"].as_object() else {
        return HostedUsage::default();
    };
    let output = counter(usage, "output_tokens").flatten();
    let (cached, writes) = match usage.get(cache_write::RESPONSES_INPUT_DETAILS) {
        None | Some(Value::Null) => (Some(None), CacheWrites::Unreported),
        Some(Value::Object(details)) => (
            counter(details, "cached_tokens"),
            CacheWrites::parse(&cache_write::RESPONSES, details),
        ),
        Some(_) => (None, CacheWrites::Invalid),
    };
    let Some(input) = counter(usage, "input_tokens") else {
        return writes.unknown_input(output);
    };
    if input
        .zip(output)
        .zip(counter(usage, "total_tokens").flatten())
        .is_some_and(|((i, o), total)| i.checked_add(o) != Some(total))
    {
        return writes.unknown_input(None);
    }
    let (Some(cached), Some(written)) = (cached, writes.total()) else {
        return writes.unknown_input(output);
    };
    if input.is_some_and(|i| cached.unwrap_or(0) > i || written > i - cached.unwrap_or(0)) {
        return writes.unknown_input(output);
    }
    HostedUsage {
        counts: [input, cached.filter(|_| input.is_some()), output],
        writes,
        reported_reads: input.is_some() && cached.is_some(),
    }
}

pub(super) fn messages_usage(value: &Value) -> Option<HostedUsage> {
    let usage = value.as_object()?;
    let output = counter(usage, "output_tokens")?;
    let writes = CacheWrites::parse(&cache_write::MESSAGES, usage);
    let (Some(input), Some(read), Some(written)) = (
        counter(usage, "input_tokens"),
        counter(usage, "cache_read_input_tokens"),
        writes.total(),
    ) else {
        return Some(writes.unknown_input(output));
    };
    // If a write is present, the absent cache-read side of this snapshot
    // cannot determine total input. Retain the measured write buckets alone.
    if read.is_none() && written != 0 {
        return Some(HostedUsage {
            counts: [None, None, output],
            writes,
            reported_reads: false,
        });
    }
    let reported_reads = read.is_some();
    let read = read.unwrap_or(0);
    let total = messages_total_input(
        input.map(i64::cast_unsigned),
        Some(read.cast_unsigned()),
        Some(written.cast_unsigned()),
    )
    .and_then(|n| i64::try_from(n).ok());
    if input.is_some() && total.is_none() {
        return Some(writes.unknown_input(output));
    }
    Some(HostedUsage {
        counts: [total, total.map(|_| read), output],
        writes,
        reported_reads: total.is_some() && reported_reads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_write_lifetimes_are_disjoint_from_reads_and_ordinary_input() {
        let usage = response_usage(&json!({"usage":{
            "input_tokens":12000,"output_tokens":50,"total_tokens":12050,
            "input_tokens_details":{"cached_tokens":4000,"cache_write_tokens":7000,
                "cache_write_tokens_details":{"ttl_30m_tokens":3000,"ttl_12h_tokens":4000}}
        }}));
        assert_eq!(usage.billable(), [None, None, Some(50)]);
        assert_eq!(usage.measured_cache(), Some((12000, 4000)));
        assert_eq!(
            usage.cache_write_evidence(),
            Some(
                json!({"state":"unpriced","input_tokens":"12000","cached_tokens":"4000",
                "ordinary_tokens":"1000","write_tokens":"7000","by_ttl":{"30m":"3000","12h":"4000"}})
            )
        );
    }

    #[test]
    fn missing_ttl_is_not_guessed_and_inconsistent_writes_are_not_billable() {
        for details in [
            json!({"cached_tokens":4,"cache_write_tokens":7}),
            json!({"cached_tokens":4,"cache_write_tokens":6,
                "cache_write_tokens_details":{"ttl_30m_tokens":2,"ttl_12h_tokens":3}}),
            json!({"cached_tokens":4,"cache_write_tokens":-1}),
            json!({"cached_tokens":4,"cache_write_tokens":4,
                "cache_write_tokens_details":{"ttl_30m_tokens":4,"ttl_other_tokens":0}}),
        ] {
            let usage = response_usage(&json!({"usage":{
                "input_tokens":10,"output_tokens":2,"input_tokens_details":details
            }}));
            assert_eq!(usage.billable(), [None, None, Some(2)]);
            assert_eq!(
                usage.cache_write_evidence(),
                Some(json!({"state":"invalid"}))
            );
        }
        let usage = response_usage(&json!({"usage":{
            "input_tokens":10,"output_tokens":2,"input_tokens_details":{"cached_tokens":4,"cache_write_tokens":6}
        }}));
        assert_eq!(usage.cache_write_evidence().unwrap()["by_ttl"], Value::Null);
        assert_eq!(usage.billable(), [None, None, Some(2)]);
    }

    #[test]
    fn confirmed_zero_and_omitted_writes_are_distinct() {
        let mut response = json!({"usage":{
            "input_tokens":10,"input_tokens_details":{"cached_tokens":4},"output_tokens":2
        }});
        let omitted = response_usage(&response);
        assert!(omitted.cache_write_observation().is_none());
        response["usage"]["input_tokens_details"]["cache_write_tokens"] = json!(0);
        let zero = response_usage(&response);
        assert_eq!(zero.billable(), omitted.billable());
        assert_eq!(
            zero.cache_write_observation(),
            Some(json!({"state":"zero"}))
        );
    }

    #[test]
    fn partial_cache_buckets_are_observable_but_not_billable() {
        use crate::{ToolUseDiagnostics, WireApi};

        for (wire, body, ttl) in [
            (
                WireApi::Responses,
                json!({"usage":{
                    "input_tokens":9,"output_tokens":2,
                    "input_tokens_details":{"cached_tokens":3,"cache_write_tokens":4,
                        "cache_write_tokens_details":{"ttl_30m_tokens":4}}
                }}),
                "30m",
            ),
            (
                WireApi::Messages,
                json!({"usage":{
                    "input_tokens":2,"output_tokens":2,"cache_read_input_tokens":3,
                    "cache_creation_input_tokens":4,
                    "cache_creation":{"ephemeral_5m_input_tokens":4}
                }}),
                "5m",
            ),
        ] {
            let mut diagnostics = ToolUseDiagnostics::default();
            diagnostics.observe_provider_usage(&body);
            let observed = diagnostics.provider_usage.unwrap();
            assert_eq!(observed.cache_write_tokens_by_ttl.len(), 1);
            assert_eq!(observed.cache_write_tokens_by_ttl.get(ttl), Some(&4));

            let usage = if wire == WireApi::Responses {
                response_usage(&body)
            } else {
                messages_usage(&body["usage"]).unwrap()
            };
            assert_eq!(usage.billable(), [None, None, Some(2)]);
            assert_eq!(
                usage.cache_write_observation(),
                Some(json!({"state":"invalid"}))
            );
        }
    }

    #[test]
    fn claude_reported_input_excludes_read_and_written_tokens() {
        let usage = messages_usage(&json!({
            "input_tokens":3,"cache_read_input_tokens":5,"cache_creation_input_tokens":7,
            "cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":5},
            "output_tokens":11
        }))
        .unwrap();
        assert_eq!(usage.billable(), [None, None, Some(11)]);
        assert_eq!(
            usage.cache_write_evidence(),
            Some(
                json!({"state":"unpriced","input_tokens":"15","cached_tokens":"5",
                "ordinary_tokens":"3","write_tokens":"7","by_ttl":{"5m":"2","1h":"5"}})
            )
        );
    }

    #[test]
    fn claude_input_overflow_retains_measured_output_only() {
        let usage = messages_usage(&json!({
            "input_tokens":i64::MAX,"cache_read_input_tokens":1,"output_tokens":2
        }))
        .unwrap();
        assert_eq!(usage.billable(), [None, None, Some(2)]);
        assert_eq!(
            usage.cache_write_observation(),
            Some(json!({"state":"invalid"}))
        );
    }
}
