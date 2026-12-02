use serde_json::Value;

pub(crate) const RESPONSES_INPUT_DETAILS: &str = "input_tokens_details";
pub(crate) const CHAT_INPUT_DETAILS: &str = "prompt_tokens_details";

/// Wire field names only. Receipts and settlement validate evidence differently.
pub(crate) struct Layout {
    pub(crate) total_field: &'static str,
    pub(crate) buckets_field: &'static str,
    pub(crate) short: Bucket,
    pub(crate) long: Bucket,
    bucket_prefix: &'static str,
    bucket_suffix: &'static str,
}

pub(crate) struct Bucket {
    pub(crate) field: &'static str,
    pub(crate) ttl: &'static str,
}

pub(crate) const MESSAGES: Layout = Layout {
    total_field: "cache_creation_input_tokens",
    buckets_field: "cache_creation",
    short: Bucket {
        field: "ephemeral_5m_input_tokens",
        ttl: "5m",
    },
    long: Bucket {
        field: "ephemeral_1h_input_tokens",
        ttl: "1h",
    },
    bucket_prefix: "ephemeral_",
    bucket_suffix: "_input_tokens",
};

pub(crate) const RESPONSES: Layout = Layout {
    total_field: "cache_write_tokens",
    buckets_field: "cache_write_tokens_details",
    short: Bucket {
        field: "ttl_30m_tokens",
        ttl: "30m",
    },
    long: Bucket {
        field: "ttl_12h_tokens",
        ttl: "12h",
    },
    bucket_prefix: "ttl_",
    bucket_suffix: "_tokens",
};

impl Layout {
    pub(crate) fn total(&self, owner: &Value) -> Option<u64> {
        owner.get(self.total_field)?.as_u64()
    }

    fn ttl<'a>(&self, field: &'a str) -> Option<&'a str> {
        let ttl = field
            .strip_prefix(self.bucket_prefix)?
            .strip_suffix(self.bucket_suffix)?;
        if ttl.len() > 10 || !matches!(ttl.as_bytes().last(), Some(b's' | b'm' | b'h')) {
            return None;
        }
        ttl[..ttl.len() - 1]
            .parse::<u32>()
            .is_ok_and(|n| n > 0)
            .then_some(ttl)
    }
}

pub(crate) fn usage_sections(usage: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(usage).chain(
        [
            RESPONSES_INPUT_DETAILS,
            CHAT_INPUT_DETAILS,
            "inputTokensDetails",
            "promptTokensDetails",
        ]
        .into_iter()
        .filter_map(|field| usage.get(field)),
    )
}

pub(crate) fn reported_total(usage: &Value) -> Option<u64> {
    RESPONSES
        .total(&usage[RESPONSES_INPUT_DETAILS])
        .or_else(|| RESPONSES.total(&usage[CHAT_INPUT_DETAILS]))
        .or_else(|| RESPONSES.total(usage))
        .or_else(|| MESSAGES.total(usage))
}

/// Diagnostic observations, with compatibility aliases and partial buckets.
pub(crate) fn reported_buckets(usage: &Value) -> impl Iterator<Item = (&str, u64)> {
    usage_sections(usage)
        .flat_map(|owner| {
            [
                (
                    owner
                        .get(MESSAGES.buckets_field)
                        .or_else(|| owner.get("cacheCreation")),
                    &MESSAGES,
                ),
                (owner.get(RESPONSES.buckets_field), &RESPONSES),
            ]
            .into_iter()
            .filter_map(|(value, layout)| value?.as_object().map(|fields| (fields, layout)))
        })
        .flat_map(|(fields, layout)| {
            fields
                .iter()
                .filter_map(move |(field, value)| Some((layout.ttl(field)?, value.as_u64()?)))
        })
}
