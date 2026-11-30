/// Visible output after the first token. Reject speeds above one token per ms.
pub fn measured_generation_output_tokens(
    output_tokens: u64,
    reasoning_tokens: u64,
    duration_ms: u64,
) -> Option<u64> {
    let visible = output_tokens
        .checked_sub(reasoning_tokens)?
        .checked_sub(1)?;
    (visible > 0 && visible <= duration_ms).then_some(visible)
}

/// Usage totals for Desktop telemetry. Logical/physical projections retain the
/// full column layout while computing only their contributing measurements.
#[macro_export]
macro_rules! usage_total_columns_sql {
    () => {
        concat!(
            $crate::usage_total_columns_sql!(@timing), ", ",
            $crate::usage_total_columns_sql!(@tokens), ", ",
            $crate::usage_total_columns_sql!(@speed), ", ",
            $crate::usage_total_columns_sql!(@cache_rate)
        )
    };
    (logical) => {
        concat!(
            $crate::usage_total_columns_sql!(@timing),
            ", 0, 0, 0, 0, 0, 0, 0, 0, ",
            $crate::usage_total_columns_sql!(@speed), ", 0, 0"
        )
    };
    (physical) => {
        concat!(
            "COUNT(*), 0, 0, 0, 0, 0, 0, 0, ",
            $crate::usage_total_columns_sql!(@tokens),
            ", 0, 0, ",
            $crate::usage_total_columns_sql!(@cache_rate)
        )
    };
    (@timing) => {
        concat!(
            "COUNT(*), \
             COALESCE(SUM(CASE WHEN success != 0 THEN 1 ELSE 0 END), 0), \
             COALESCE(SUM(latency_ms), 0), \
             COALESCE(SUM(CASE WHEN is_image_usage = 0 THEN ttft_ms END), 0), \
             COUNT(CASE WHEN is_image_usage = 0 THEN ttft_ms END), ",
            $crate::usage_total_columns_sql!(@sum_when generation_sample, "generation_ms"),
            ", COUNT(CASE WHEN ", $crate::usage_total_columns_sql!(@generation_sample), " THEN generation_ms END), ",
            $crate::usage_total_columns_sql!(@sum_when generation_sample, $crate::usage_total_columns_sql!(@visible_output))
        )
    };
    (@tokens) => {
        "COALESCE(SUM(input_tokens), 0), COALESCE(SUM(cached_input_tokens), 0), \
         COUNT(cached_input_tokens), COALESCE(SUM(cache_write_input_tokens), 0), \
         COUNT(cache_write_input_tokens), COALESCE(SUM(reasoning_tokens), 0), \
         COALESCE(SUM(output_tokens), 0), COALESCE(SUM(total_tokens), 0)"
    };
    (@speed) => {
        concat!(
            $crate::usage_total_columns_sql!(@sum_when latency_sample, "MAX(COALESCE(output_tokens, 0), 0)"),
            ", ",
            $crate::usage_total_columns_sql!(@sum_when latency_sample, "latency_ms")
        )
    };
    (@cache_rate) => {
        concat!(
            $crate::usage_total_columns_sql!(@sum_when cache_pair, "input_tokens"),
            ", ",
            $crate::usage_total_columns_sql!(@sum_when cache_pair, "cached_input_tokens")
        )
    };
    (@generation_sample) => {
        $crate::usage_total_columns_sql!(@timed_text $crate::usage_total_columns_sql!(@visible_output), "generation_ms")
    };
    (@latency_sample) => {
        $crate::usage_total_columns_sql!(@timed_text "COALESCE(output_tokens, 0)", "latency_ms")
    };
    (@visible_output) => {
        "MAX(COALESCE(output_tokens, 0) - COALESCE(reasoning_tokens, 0) - 1, 0)"
    };
    (@timed_text $tokens:expr, $duration:literal) => {
        concat!(
            "is_image_usage = 0 AND success != 0 AND ", $tokens, " > 0 AND ",
            $duration, " > 0 AND ", $tokens, " <= ", $duration
        )
    };
    (@cache_pair) => {
        "input_tokens > 0 AND cached_input_tokens BETWEEN 0 AND input_tokens"
    };
    (@sum_when $predicate:ident, $value:expr) => {
        concat!(
            "COALESCE(SUM(CASE WHEN ", $crate::usage_total_columns_sql!(@$predicate),
            " THEN ", $value, " ELSE 0 END), 0)"
        )
    };
}

#[cfg(test)]
mod tests {
    use super::measured_generation_output_tokens;

    #[test]
    fn generation_uses_only_visible_output_within_the_measured_time() {
        for (output, reasoning, ms, expected) in [
            (61, 10, 50, Some(50)),
            (62, 10, 50, None),
            (11, 10, 50, None),
            (9, 10, 50, None),
            (0, 0, 50, None),
            (2, 0, 0, None),
            (2, 0, 1, Some(1)),
            (u64::MAX, u64::MAX - 2, 1, Some(1)),
        ] {
            assert_eq!(
                measured_generation_output_tokens(output, reasoning, ms),
                expected
            );
        }
    }
}
