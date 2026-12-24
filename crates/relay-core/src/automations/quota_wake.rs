use crate::quota::{QuotaSnapshot, QuotaTransition, QuotaWindow, QuotaWindowKind};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

mod coordinator;
mod policy;

pub use policy::{
    AccountSelector, WakeAdapterPolicy, WakeExecutionPolicy, WakeModel, WakeModelPolicy, WakeTask,
    WakeTaskSettings, WakeTaskValidationError, WakeTrigger,
};

const MAX_WAKE_ATTEMPTS: u8 = 2;
const MAX_WAKE_JITTER_SECONDS: u32 = 3_600;
const DEFAULT_WAKE_JITTER_SECONDS: u32 = 30;
const MAX_VERIFICATION_DELAY_MS: u64 = 10 * 60_000;
const MAX_OUTPUT_TOKEN_CAP: u16 = 256;

/// Rank eligible readers by errors, presence of a primary observation, then connector preference.
pub fn wake_quota_reader_rank(
    quota: &QuotaSnapshot,
    preferred_connector: bool,
) -> (bool, bool, bool) {
    let reported = quota.primary.as_ref().is_some_and(|window| {
        window.available_basis_points.is_some() || window.explicitly_full.is_some()
    });
    (quota.error.is_some(), !reported, !preferred_connector)
}

pub fn fresh_full_primary(quota: &QuotaSnapshot, now_ms: u64) -> Option<&QuotaWindow> {
    quota.primary.as_ref().filter(|window| {
        quota.error.is_none()
            && !quota.limit_reached
            && window.kind == QuotaWindowKind::Primary
            && window.is_fully_available()
            && window
                .reset_at_ms
                .is_none_or(|at| at <= window.observed_at_ms || at > now_ms)
            && now_ms
                .checked_sub(window.observed_at_ms)
                .is_some_and(|age| age <= crate::scheduler::QUOTA_STALE_AFTER_MS)
    })
}

pub fn full_primary_transition(
    window: &QuotaWindow,
    transitions: &[QuotaTransition],
) -> Option<QuotaTransition> {
    let fingerprint = window
        .full_transition_fingerprint
        .as_ref()
        .filter(|id| !id.trim().is_empty())?;
    Some(
        transitions
            .iter()
            .find(|edge| {
                edge.window_kind == QuotaWindowKind::Primary && &edge.fingerprint == fingerprint
            })
            .cloned()
            .unwrap_or_else(|| QuotaTransition {
                window_kind: QuotaWindowKind::Primary,
                fingerprint: fingerprint.clone(),
                transitioned_at_ms: window
                    .reset_at_ms
                    .filter(|time| *time <= window.observed_at_ms)
                    .or_else(|| {
                        window
                            .window_start_ms
                            .filter(|time| *time <= window.observed_at_ms)
                    })
                    .unwrap_or(window.observed_at_ms),
            }),
    )
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeOutcome {
    Confirmed,
    Unconfirmed,
    SkippedAlreadyStarted,
    SkippedDuplicate,
    SkippedIneligible,
    SkippedCapacity,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeHistory {
    pub task_id: String,
    pub account_id: String,
    pub window_kind: QuotaWindowKind,
    pub transition_fingerprint: String,
    pub model_id: Option<String>,
    pub trigger: WakeTrigger,
    pub attempt: u8,
    pub outcome: WakeOutcome,
    pub started_at_ms: u64,
    pub completed_at_ms: u64,
    pub latency_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub error_code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeExecutionRequest {
    pub account_id: String,
    pub model_id: String,
    pub window_kind: QuotaWindowKind,
    pub output_token_cap: u16,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeVerificationMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_reader_account_id: Option<String>,
    pub window_kind: QuotaWindowKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transitioned_at_ms: Option<u64>,
    pub baseline_window: Option<QuotaWindow>,
    pub verify_after_ms: u64,
}

impl WakeVerificationMetadata {
    pub fn reader_id<'a>(&'a self, member_id: &'a str) -> &'a str {
        self.quota_reader_account_id.as_deref().unwrap_or(member_id)
    }

    pub fn has_natural_use_since_transition(&self, last_used_at_ms: Option<u64>) -> bool {
        self.transitioned_at_ms
            .or_else(|| {
                self.baseline_window
                    .as_ref()
                    .map(|window| window.observed_at_ms)
            })
            .zip(last_used_at_ms)
            .is_some_and(|(transition, used)| used >= transition)
    }
}

pub struct WakeQuotaObservation<'a> {
    pub reader_account_id: &'a str,
    pub window: Option<&'a QuotaWindow>,
    pub transition: &'a crate::quota::QuotaTransition,
    pub last_natural_use_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeVerificationOutcome {
    ConfirmedQuotaConsumed,
    ConfirmedCountdownAdvanced,
    Unconfirmed,
}

pub fn verify_wake_countdown(
    before: Option<&QuotaWindow>,
    after: Option<&QuotaWindow>,
) -> WakeVerificationOutcome {
    let (Some(before), Some(after)) = (before, after) else {
        return WakeVerificationOutcome::Unconfirmed;
    };
    if before.kind != after.kind
        || after.observed_at_ms <= before.observed_at_ms
        || !known_full_state(before)
        || !known_full_state(after)
        || !before.is_fully_available()
    {
        return WakeVerificationOutcome::Unconfirmed;
    }
    if !after.is_fully_available() {
        return WakeVerificationOutcome::ConfirmedQuotaConsumed;
    }
    let before_reset = before.reset_at_ms.unwrap_or_default();
    let after_reset = after.reset_at_ms.unwrap_or_default();
    let before_remaining = before_reset.saturating_sub(before.observed_at_ms);
    let after_remaining = after_reset.saturating_sub(after.observed_at_ms);
    // A relative reset timestamp can advance just because the read ran later.
    if after_reset.saturating_sub(before_reset) > 1_000
        && after_remaining.saturating_sub(before_remaining) > 1_000
    {
        return WakeVerificationOutcome::ConfirmedCountdownAdvanced;
    }
    WakeVerificationOutcome::Unconfirmed
}

fn known_full_state(window: &QuotaWindow) -> bool {
    window.explicitly_full.is_some() || window.available_basis_points.is_some()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum WakeCycleStatus {
    Pending,
    InFlight,
    Completed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WakeCycle {
    key: String,
    status: WakeCycleStatus,
    task_id: String,
    account_id: String,
    window_kind: QuotaWindowKind,
    transition_fingerprint: String,
    trigger: WakeTrigger,
    requires_confirmation: bool,
    request: Option<WakeExecutionRequest>,
    verification: Option<WakeVerificationMetadata>,
    jitter_seconds: u32,
    max_attempts: u8,
    attempts_started: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    retry_proven_unsent: bool,
    due_at_ms: u64,
    recorded_at_ms: u64,
}

impl WakeCycle {
    fn schedule(&self) -> Option<WakeSchedule> {
        if self.status != WakeCycleStatus::Pending {
            return None;
        }
        Some(WakeSchedule {
            cycle_key: self.key.clone(),
            due_at_ms: self.due_at_ms,
            attempts_started: self.attempts_started,
            max_attempts: self.max_attempts,
            request: self.request.clone()?,
        })
    }

    fn finish(&mut self, now_ms: u64) {
        self.status = WakeCycleStatus::Completed;
        self.request = None;
        self.verification = None;
        self.retry_proven_unsent = false;
        self.recorded_at_ms = now_ms;
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeAutomationState {
    max_cycles: usize,
    max_history: usize,
    cycles: VecDeque<WakeCycle>,
    history: VecDeque<WakeHistory>,
}

impl WakeAutomationState {
    pub fn new(max_cycles: usize, max_history: usize) -> Result<Self, &'static str> {
        if max_cycles == 0 || max_history == 0 {
            return Err("wake state bounds must be positive");
        }
        Ok(Self {
            max_cycles,
            max_history,
            cycles: VecDeque::new(),
            history: VecDeque::new(),
        })
    }

    pub fn history(&self) -> &VecDeque<WakeHistory> {
        &self.history
    }

    /// Migrate a task's unfinished cycles without changing attempts, due times,
    /// or completed history. Used when a host retires manual execution.
    pub fn clear_task_confirmation_requirement(&mut self, task_id: &str) {
        for cycle in &mut self.cycles {
            if cycle.task_id == task_id && cycle.status != WakeCycleStatus::Completed {
                cycle.requires_confirmation = false;
            }
        }
    }
}

#[derive(Clone)]
pub struct WakeCoordinator {
    state: WakeAutomationState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WakeDecision {
    Scheduled(WakeSchedule),
    Skipped(WakeOutcome),
    Rejected(WakeTaskValidationError),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeSchedule {
    pub cycle_key: String,
    pub due_at_ms: u64,
    pub attempts_started: u8,
    pub max_attempts: u8,
    pub request: WakeExecutionRequest,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakePermit {
    pub cycle_key: String,
    pub task_id: String,
    pub account_id: String,
    pub window_kind: QuotaWindowKind,
    pub transition_fingerprint: String,
    pub model_id: String,
    pub trigger: WakeTrigger,
    pub requires_confirmation: bool,
    pub verification_delay_ms: u64,
    pub output_token_cap: u16,
    pub attempt: u8,
    pub due_at_ms: u64,
    pub reserved_at_ms: u64,
    pub request: WakeExecutionRequest,
    pub verification: WakeVerificationMetadata,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeCompletionOutcome {
    Confirmed,
    Unconfirmed,
    Skipped,
    Failed,
    /// The generation was not dispatched and the failure permits another attempt.
    RetryableBeforeDispatch {
        retry_after_ms: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WakeCompletion {
    pub outcome: WakeCompletionOutcome,
    pub completed_at_ms: u64,
    pub latency_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub error_code: Option<String>,
}

pub(super) fn is_safe_id(identifier: &str) -> bool {
    crate::is_ascii_token(identifier.trim(), 64)
}

#[cfg(test)]
mod tests;
