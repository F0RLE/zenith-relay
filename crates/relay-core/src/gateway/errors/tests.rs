use super::*;
mod upstream_scopes;
use crate::ErrorOrigin;
use crate::scheduler::rotation::ExecutionCertainty;
use axum::body::to_bytes;
use std::time::{Duration, UNIX_EPOCH};

mod diagnostics;
mod failure_effects;
mod provider_limits;
mod rate_hints;
mod relay_capacity;
mod request_recovery;
mod request_terminal;
mod retry_clocks;
mod retry_hints;
mod siwc;
mod siwc_ambiguity;
mod status_categories;
mod workspace;

fn upstream_event_failure_category(
    event_type: Option<&str>,
    payload: &Value,
) -> Option<&'static str> {
    UpstreamEvent::new(payload).failure_category(event_type)
}
