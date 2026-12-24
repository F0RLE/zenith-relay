use super::{
    MAX_OUTPUT_TOKEN_CAP, MAX_VERIFICATION_DELAY_MS, MAX_WAKE_ATTEMPTS, MAX_WAKE_JITTER_SECONDS,
    is_safe_id,
};
use crate::accounts::AccountRecord;
use crate::quota::QuotaWindowKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MODEL_RANK_STRIDE: u32 = 4_096;

fn model_lightness_rank(model: &str, index: usize) -> u32 {
    let model_id = crate::model_id_key(model);
    let tier = if model_id.contains("nano") {
        0
    } else if model_id.contains("mini") {
        1
    } else {
        2
    };
    tier * MODEL_RANK_STRIDE
        + u32::try_from(index)
            .unwrap_or(u32::MAX)
            .min(MODEL_RANK_STRIDE - 1)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "values")]
pub enum AccountSelector {
    AllEligible,
    AccountIds(BTreeSet<String>),
    Tags(BTreeSet<String>),
}

impl AccountSelector {
    pub fn matches(&self, account: &AccountRecord) -> bool {
        match self {
            Self::AllEligible => true,
            Self::AccountIds(ids) => ids.contains(&account.id),
            Self::Tags(tags) => !tags.is_disjoint(&account.tags),
        }
    }

    pub(super) fn is_valid(&self) -> bool {
        match self {
            Self::AllEligible => true,
            Self::AccountIds(ids) | Self::Tags(ids) => !ids.is_empty(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum WakeModelPolicy {
    LightestSupported,
    Explicit(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "seconds")]
pub enum WakeTrigger {
    QuotaFull,
    Daily,
    Weekly,
    Interval(u64),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeExecutionPolicy {
    Automatic,
    RequireConfirmation,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeTaskSettings {
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    pub account_selector: AccountSelector,
    pub model_policy: WakeModelPolicy,
    #[serde(default = "quota_full_trigger")]
    pub trigger: WakeTrigger,
    #[serde(default)]
    pub weekly_reset_remaining_basis_points: Option<u16>,
    #[serde(default)]
    pub jitter_seconds: u32,
    #[serde(default = "default_attempt_limit")]
    pub max_attempts_per_cycle: u8,
}

impl WakeTaskSettings {
    pub fn into_task(
        self,
        id: String,
        created_at_ms: u64,
        updated_at_ms: u64,
    ) -> Result<WakeTask, WakeTaskValidationError> {
        let (window, model_policy) = if self.trigger == WakeTrigger::Weekly {
            (
                QuotaWindowKind::Secondary,
                WakeModelPolicy::LightestSupported,
            )
        } else {
            let policy = match self.model_policy {
                WakeModelPolicy::Explicit(id) => WakeModelPolicy::Explicit(id.trim().to_owned()),
                WakeModelPolicy::LightestSupported => WakeModelPolicy::LightestSupported,
            };
            (QuotaWindowKind::Primary, policy)
        };
        let task = WakeTask {
            id,
            enabled: self.enabled,
            account_selector: self.account_selector,
            window_kinds: [window].into(),
            model_policy,
            trigger: self.trigger,
            weekly_reset_remaining_basis_points: self.weekly_reset_remaining_basis_points,
            fallback_schedule: None,
            execution_policy: WakeExecutionPolicy::Automatic,
            jitter_seconds: self.jitter_seconds,
            max_attempts_per_cycle: self.max_attempts_per_cycle,
            created_at_ms,
            updated_at_ms,
        };
        task.validate()?;
        Ok(task)
    }
}

fn enabled_by_default() -> bool {
    true
}

fn default_attempt_limit() -> u8 {
    1
}

fn quota_full_trigger() -> WakeTrigger {
    WakeTrigger::QuotaFull
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeTask {
    pub id: String,
    pub enabled: bool,
    pub account_selector: AccountSelector,
    pub window_kinds: BTreeSet<QuotaWindowKind>,
    pub model_policy: WakeModelPolicy,
    pub trigger: WakeTrigger,
    /// Opt-in weekly redemption threshold. None preserves reserve behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_reset_remaining_basis_points: Option<u16>,
    pub fallback_schedule: Option<WakeTrigger>,
    pub execution_policy: WakeExecutionPolicy,
    pub jitter_seconds: u32,
    pub max_attempts_per_cycle: u8,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

impl WakeTask {
    pub fn validate(&self) -> Result<(), WakeTaskValidationError> {
        if !is_safe_id(&self.id) {
            return Err(WakeTaskValidationError::InvalidId);
        }
        if self.fallback_schedule.is_some()
            || !matches!(self.trigger, WakeTrigger::QuotaFull | WakeTrigger::Weekly)
        {
            return Err(WakeTaskValidationError::UnsupportedSchedule);
        }
        if !self.account_selector.is_valid() {
            return Err(WakeTaskValidationError::InvalidAccountSelector);
        }
        if self.window_kinds.is_empty() {
            return Err(WakeTaskValidationError::InvalidWindowSelection);
        }
        if self.trigger == WakeTrigger::Weekly
            && (self.window_kinds != BTreeSet::from([QuotaWindowKind::Secondary])
                || self.execution_policy != WakeExecutionPolicy::Automatic)
        {
            return Err(WakeTaskValidationError::UnsupportedSchedule);
        }
        if self
            .weekly_reset_remaining_basis_points
            .is_some_and(|threshold| threshold > 10_000 || self.trigger != WakeTrigger::Weekly)
        {
            return Err(WakeTaskValidationError::UnsupportedSchedule);
        }
        if matches!(&self.model_policy, WakeModelPolicy::Explicit(id) if id.trim().is_empty()) {
            return Err(WakeTaskValidationError::InvalidModelPolicy);
        }
        if !(1..=MAX_WAKE_ATTEMPTS).contains(&self.max_attempts_per_cycle) {
            return Err(WakeTaskValidationError::InvalidAttemptLimit);
        }
        if self.jitter_seconds > MAX_WAKE_JITTER_SECONDS {
            return Err(WakeTaskValidationError::InvalidJitter);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WakeTaskValidationError {
    InvalidId,
    UnsupportedSchedule,
    InvalidAccountSelector,
    InvalidWindowSelection,
    InvalidModelPolicy,
    InvalidAttemptLimit,
    InvalidJitter,
    InvalidAdapterPolicy,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeModel {
    pub id: String,
    pub lightness_rank: u32,
    pub wake_capable: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeAdapterPolicy {
    pub windows_requiring_activity: BTreeSet<QuotaWindowKind>,
    pub models: Vec<WakeModel>,
    pub verification_delay_ms: u64,
    pub output_token_cap: u16,
}

impl WakeAdapterPolicy {
    pub fn countdown<'a>(
        windows_requiring_activity: BTreeSet<QuotaWindowKind>,
        eligible_models: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        Self {
            windows_requiring_activity,
            models: eligible_models
                .into_iter()
                .enumerate()
                .map(|(index, id)| WakeModel {
                    id: id.to_owned(),
                    lightness_rank: model_lightness_rank(id, index),
                    wake_capable: true,
                })
                .collect(),
            verification_delay_ms: 5_000,
            output_token_cap: 8,
        }
    }

    pub(super) fn is_valid(&self) -> bool {
        self.verification_delay_ms <= MAX_VERIFICATION_DELAY_MS
            && (1..=MAX_OUTPUT_TOKEN_CAP).contains(&self.output_token_cap)
    }
}

pub(super) fn select_model(policy: &WakeModelPolicy, models: &[WakeModel]) -> Option<String> {
    match policy {
        WakeModelPolicy::LightestSupported => models
            .iter()
            .filter(|model| model.wake_capable && !model.id.trim().is_empty())
            .min_by(|left, right| {
                left.lightness_rank
                    .cmp(&right.lightness_rank)
                    .then_with(|| left.id.cmp(&right.id))
            })
            .map(|model| model.id.clone()),
        WakeModelPolicy::Explicit(id) => models
            .iter()
            .find(|model| model.wake_capable && model.id.eq_ignore_ascii_case(id.trim()))
            .map(|model| model.id.clone()),
    }
}
