/// Order snapshots of the same account by generation, then by issue time.
/// Older account records may not know the issue time.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TokenVersion {
    pub generation: u64,
    pub issued_at_ms: Option<u64>,
}

impl TokenVersion {
    pub const fn known(generation: u64, issued_at_ms: u64) -> Self {
        Self {
            generation,
            issued_at_ms: Some(issued_at_ms),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_precedes_time_and_unknown_time_is_not_newer() {
        let legacy = TokenVersion {
            generation: 7,
            issued_at_ms: None,
        };
        let first = TokenVersion::known(7, 0);
        let later = TokenVersion::known(7, 100);
        let rotated = TokenVersion::known(8, 50);
        assert!(TokenVersion::known(6, u64::MAX) < legacy);
        assert!(legacy < first);
        assert!(first < later);
        assert!(later < rotated);
    }
}
