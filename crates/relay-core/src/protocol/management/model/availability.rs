use super::{AccountSummary, OperationalStatus, SourceSummary};

/// Counts pooled source and account candidates that are currently eligible
/// for rotation. This is a snapshot statistic, not scheduler admission.
pub fn pool_candidate_count(sources: &[SourceSummary], accounts: &[AccountSummary]) -> usize {
    sources
        .iter()
        .filter(|source| {
            source.in_pool
                && source.supports_any_wire_api()
                && source.operational_status == OperationalStatus::Rotation
        })
        .count()
        + accounts
            .iter()
            .filter(|account| {
                account.in_pool && account.operational_status == OperationalStatus::Rotation
            })
            .count()
}

/// Returns whether an enabled pooled API source has a route for this model.
/// Account membership is counted separately by callers.
pub fn model_has_api_source_route(sources: &[SourceSummary], model: &str) -> bool {
    sources.iter().any(|source| {
        source.enabled
            && source.in_pool
            && !source.draining
            && source.secret_available
            && source
                .models_for_any_wire_api()
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(model))
    })
}
