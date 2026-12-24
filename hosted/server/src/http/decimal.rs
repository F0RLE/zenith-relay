/// A nonnegative integer written in base 10, without a sign or leading zeroes.
pub(crate) fn parse_nonnegative_i64(raw: &str) -> Option<i64> {
    match raw.as_bytes() {
        [b'0'] => Some(0),
        [b'1'..=b'9', ..] if raw.len() <= 19 => raw.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_nonnegative_i64;

    #[test]
    fn accepts_only_canonical_nonnegative_integers_within_i64() {
        for (raw, expected) in [
            ("0", 0),
            ("1", 1),
            ("1000000", 1_000_000),
            ("9007199254740993", 9_007_199_254_740_993),
            ("9223372036854775807", i64::MAX),
        ] {
            assert_eq!(parse_nonnegative_i64(raw), Some(expected), "{raw:?}");
        }
        for raw in [
            "",
            "00",
            "01",
            "+1",
            "-0",
            "-1",
            " 1",
            "1\n",
            "1.0",
            "1_000",
            "1٢",
            "１",
            "9223372036854775808",
            "10000000000000000000",
        ] {
            assert_eq!(parse_nonnegative_i64(raw), None, "{raw:?}");
        }
    }
}
