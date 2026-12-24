use super::{
    DEFAULT_FULL_THRESHOLD_BASIS_POINTS, QuotaNormalizationError, QuotaTransition, QuotaWindow,
    QuotaWindowInput, QuotaWindowKind,
};
use sha2::{Digest, Sha256};

impl QuotaWindow {
    pub fn normalize(
        quota_input: QuotaWindowInput,
        previous_window: Option<&Self>,
    ) -> Result<Self, QuotaNormalizationError> {
        let available_basis_points = quota_input
            .available_percent
            .map(percent_to_basis_points)
            .transpose()?;
        let fully_available = quota_input.explicitly_full.unwrap_or_else(|| {
            available_basis_points
                .is_some_and(|basis_points| basis_points >= DEFAULT_FULL_THRESHOLD_BASIS_POINTS)
        });
        let reset_at_ms = quota_input
            .reset
            .map(|reset| reset.normalize_ms(quota_input.observed_at_ms));
        let full_transition_fingerprint = if fully_available {
            previous_window
                .filter(|previous_window| {
                    previous_window.is_fully_available()
                        && !full_cycle_changed(previous_window, &quota_input, reset_at_ms)
                })
                .and_then(|previous_window| previous_window.full_transition_fingerprint.clone())
                .or_else(|| {
                    Some(cycle_fingerprint(
                        false,
                        quota_input.kind,
                        reset_at_ms,
                        quota_input.window_minutes,
                        quota_input.provider_cycle_id.as_deref(),
                        quota_input.observed_at_ms,
                    ))
                })
        } else {
            None
        };
        let mut window = Self {
            kind: quota_input.kind,
            provider_cycle_id: quota_input.provider_cycle_id,
            window_start_ms: quota_input.window_minutes.and_then(|minutes| {
                reset_at_ms.map(|reset| reset.saturating_sub(u64::from(minutes) * 60_000))
            }),
            available_basis_points,
            explicitly_full: quota_input.explicitly_full,
            reset_at_ms,
            window_minutes: quota_input.window_minutes,
            observed_at_ms: quota_input.observed_at_ms,
            full_transition_fingerprint,
            exhaustion_transition_fingerprint: None,
        };
        window.reconcile_exhaustion_fingerprint(previous_window);
        Ok(window)
    }

    pub fn is_fully_available(&self) -> bool {
        self.explicitly_full.unwrap_or_else(|| {
            self.available_basis_points
                .is_some_and(|basis_points| basis_points >= DEFAULT_FULL_THRESHOLD_BASIS_POINTS)
        })
    }

    pub fn is_exhausted(&self) -> bool {
        self.available_basis_points == Some(0)
    }

    pub(crate) fn reconcile_exhaustion_fingerprint(&mut self, previous: Option<&Self>) {
        // Another zero does not lift a saved redemption fence for this window.
        self.exhaustion_transition_fingerprint = self.is_exhausted().then(|| {
            previous
                .filter(|window| {
                    self.kind == window.kind
                        && window.is_exhausted()
                        && !self.has_new_exhaustion_window(window)
                })
                .unwrap_or(self)
                .exhaustion_fingerprint()
        });
    }

    fn has_new_exhaustion_window(&self, previous: &Self) -> bool {
        self.observed_at_ms > previous.observed_at_ms
            && self.explicitly_full != Some(true)
            && self.window_minutes == previous.window_minutes
            && previous
                .reset_at_ms
                .is_some_and(|deadline| self.running_window_starts_at_or_after(deadline))
    }

    pub(crate) fn running_window_starts_at_or_after(&self, deadline: u64) -> bool {
        deadline != 0
            && self
                .reset_at_ms
                .filter(|reset| *reset > self.observed_at_ms)
                .zip(self.window_minutes.filter(|minutes| *minutes != 0))
                .and_then(|(reset, minutes)| reset.checked_sub(u64::from(minutes) * 60_000))
                .is_some_and(|start| (deadline..=self.observed_at_ms).contains(&start))
    }

    pub(crate) fn is_empty_provider_placeholder(&self) -> bool {
        self.kind == QuotaWindowKind::Secondary
            && self.available_basis_points == Some(10_000)
            && self.window_minutes.unwrap_or_default() == 0
            && self
                .reset_at_ms
                .is_none_or(|reset_at_ms| reset_at_ms <= self.observed_at_ms)
    }

    pub fn full_transition_from(&self, previous_window: Option<&Self>) -> Option<QuotaTransition> {
        let previous_window = previous_window?;
        (previous_window.kind == self.kind
            && self.is_fully_available()
            && (!previous_window.is_fully_available()
                || self
                    .full_transition_fingerprint
                    .as_ref()
                    .zip(previous_window.full_transition_fingerprint.as_ref())
                    .is_some_and(|(current, previous)| current != previous)))
        .then(|| QuotaTransition {
            window_kind: self.kind,
            fingerprint: self.full_transition_fingerprint.clone().unwrap_or_else(|| {
                cycle_fingerprint(
                    false,
                    self.kind,
                    self.reset_at_ms,
                    self.window_minutes,
                    None,
                    self.observed_at_ms,
                )
            }),
            transitioned_at_ms: self.observed_at_ms,
        })
    }

    pub fn exhaustion_transition_from(
        &self,
        previous_window: Option<&Self>,
    ) -> Option<QuotaTransition> {
        let previous_window = previous_window?;
        if previous_window.kind != self.kind
            || (previous_window.is_exhausted() && !self.has_new_exhaustion_window(previous_window))
        {
            return None;
        }
        self.exhaustion_transition()
    }

    /// Returns the stable exhaustion identity for the current window. This is
    /// used by recovery automations when the process starts after the provider
    /// has already reported an exhausted window and no edge transition exists
    /// in the current refresh response.
    pub fn exhaustion_transition(&self) -> Option<QuotaTransition> {
        self.is_exhausted().then(|| QuotaTransition {
            window_kind: self.kind,
            fingerprint: self.exhaustion_fingerprint(),
            transitioned_at_ms: self.observed_at_ms,
        })
    }

    fn exhaustion_fingerprint(&self) -> String {
        self.exhaustion_transition_fingerprint
            .clone()
            .unwrap_or_else(|| {
                cycle_fingerprint(
                    true,
                    self.kind,
                    self.reset_at_ms,
                    self.window_minutes,
                    self.provider_cycle_id.as_deref(),
                    self.observed_at_ms,
                )
            })
    }
}

fn full_cycle_changed(
    previous: &QuotaWindow,
    input: &QuotaWindowInput,
    reset_at_ms: Option<u64>,
) -> bool {
    if let Some((previous_cycle, current_cycle)) = previous
        .provider_cycle_id
        .as_deref()
        .zip(input.provider_cycle_id.as_deref())
        && !previous_cycle.trim().is_empty()
        && !current_cycle.trim().is_empty()
        && previous_cycle != current_cycle
        && input.observed_at_ms >= previous.observed_at_ms
    {
        return true;
    }
    // Starting an idle timer is the same cycle. Expiring a running timer
    // can produce either a new deadline or an idle window with zero seconds.
    previous
        .reset_at_ms
        .filter(|reset| *reset > previous.observed_at_ms)
        .zip(reset_at_ms)
        .is_some_and(|(previous_reset, current_reset)| {
            input.observed_at_ms >= previous_reset && current_reset >= input.observed_at_ms
        })
}

fn percent_to_basis_points(percent: f64) -> Result<u16, QuotaNormalizationError> {
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return Err(QuotaNormalizationError::InvalidPercentage);
    }
    let rounded = (percent * 100.0).round() as u16;
    // Exhausted and exactly full are evidence, not rounding artifacts.
    Ok(if percent > 0.0 && percent < 100.0 {
        rounded.clamp(1, 9_999)
    } else {
        rounded
    })
}

fn cycle_fingerprint(
    exhausted: bool,
    kind: QuotaWindowKind,
    reset_at_ms: Option<u64>,
    window_minutes: Option<u32>,
    provider_cycle_id: Option<&str>,
    observed_at_ms: u64,
) -> String {
    let identity = format!(
        "{kind:?}\0{}\0{}\0{}\0{observed_at_ms}",
        reset_at_ms.unwrap_or_default(),
        window_minutes.unwrap_or_default(),
        provider_cycle_id.unwrap_or_default().trim(),
    );
    let text = if exhausted {
        format!("exhausted\0{identity}")
    } else {
        identity
    };
    hex::encode(Sha256::digest(text.as_bytes()))
}
