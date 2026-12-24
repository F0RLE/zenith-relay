use crate::quota::QuotaSnapshot;
use std::future::Future;

mod reference;
pub use reference::{LinkedQuotaProjection, LinkedQuotaSource};

/// Authority follows the issuing adapter. A linked observation must not
/// transitively become a native reading for another grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuotaReader {
    Unsupported,
    LinkedOnly,
    NativeOnly,
    SharedEstimate,
    SharedLimit,
}

pub fn supports_native_quota(kind: impl Into<QuotaReader>) -> bool {
    let role = kind.into();
    role == QuotaReader::NativeOnly || shares_quota(role)
}

/// A private counter may be monitored for its owner but cannot drive another
/// grant's refresh, wake task, budget or remaining-capacity estimate.
pub fn shares_quota(kind: impl Into<QuotaReader>) -> bool {
    matches!(
        kind.into(),
        QuotaReader::SharedEstimate | QuotaReader::SharedLimit
    )
}

pub fn uses_linked_quota(kind: impl Into<QuotaReader>) -> bool {
    kind.into() == QuotaReader::LinkedOnly
}

/// Hosts establish selection, grant and plan access before consulting readers.
pub fn accepts_linked_quota(
    method: impl Into<QuotaReader>,
    health: crate::CandidateHealth,
    draining: bool,
    quota: &QuotaSnapshot,
) -> bool {
    uses_linked_quota(method)
        && health.is_eligible()
        && !draining
        && !quota.has_reported_base_quota()
}

pub type ReaderPriority = (bool, bool, bool, u64);

/// Read valid grants first, preferring a shared limit to an estimate.
pub fn reader_priority(
    kind: impl Into<QuotaReader>,
    quota: &QuotaSnapshot,
    access_only_expiry_ms: Option<u64>,
    now_ms: u64,
) -> ReaderPriority {
    (
        access_only_expiry_ms.is_none_or(|expiry| expiry > now_ms),
        kind.into() == QuotaReader::SharedLimit,
        quota.error.is_none(),
        quota
            .standard_windows()
            .map(|window| window.observed_at_ms)
            .min()
            .unwrap_or(0),
    )
}

/// Prefer a usable reading, then a successful read without counters, then the
/// primary reader's failure. Never issue another read after obtaining quota.
pub async fn read_in_order<T, R, E, F>(
    first: T,
    remaining: impl IntoIterator<Item = T>,
    mut read: impl FnMut(T) -> F,
    usable: impl Fn(&R) -> bool,
) -> Result<R, E>
where
    F: Future<Output = Result<R, E>>,
{
    let mut result = read(first).await;
    for reader in remaining {
        if result.as_ref().is_ok_and(&usable) {
            break;
        }
        let fallback = read(reader).await;
        if (result.is_err() && fallback.is_ok()) || fallback.as_ref().is_ok_and(&usable) {
            result = fallback;
        }
    }
    result
}
