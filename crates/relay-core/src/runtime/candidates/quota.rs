use super::super::{GatewayRuntime, PassiveQuotaState};
use crate::accounts::{AccountAuthState, AccountHealthRecovery};
use crate::error_codes;
use crate::quota::QuotaSnapshot;
use crate::{CandidateHealth, CandidateQuota, CandidateQuotaState, UsageEvent};
use reqwest::{StatusCode, header::HeaderMap};
use std::sync::atomic::Ordering;

const PASSIVE_QUOTA_PERSIST_DEBOUNCE_MS: u64 = 5_000;

enum AccountQuotaObservation<'a> {
    Persisted(&'a QuotaSnapshot),
    CodexHeaders(&'a HeaderMap),
    ReportedPrimaryExhaustion,
}

impl AccountQuotaObservation<'_> {
    fn apply(
        self,
        passive: Option<&mut PassiveQuotaState>,
        observed_at_ms: u64,
        stale_after_ms: u64,
    ) -> Option<CandidateQuotaState> {
        let project = |snapshot: &QuotaSnapshot| {
            CandidateQuotaState::from_snapshot(snapshot, observed_at_ms, stale_after_ms)
        };
        match self {
            Self::Persisted(incoming) => {
                let effective = if let Some(passive) = passive {
                    reconcile_passive_quota_snapshot(passive, incoming, observed_at_ms);
                    &passive.snapshot
                } else {
                    incoming
                };
                Some(project(effective))
            }
            Self::CodexHeaders(headers) => {
                let passive = passive?;
                let merged = crate::providers::chatgpt::merge_codex_quota_headers(
                    &passive.snapshot,
                    headers,
                    observed_at_ms,
                )?;
                if merged == passive.snapshot {
                    return None;
                }
                let previous = CandidateQuota::from_snapshot(
                    &passive.snapshot,
                    observed_at_ms,
                    stale_after_ms,
                );
                let quota = project(&merged);
                passive.force_persist |= (previous == CandidateQuota::Exhausted)
                    != (quota.quota == CandidateQuota::Exhausted);
                passive.snapshot = merged;
                passive.dirty = true;
                Some(quota)
            }
            Self::ReportedPrimaryExhaustion => {
                let passive = passive?;
                if !passive
                    .snapshot
                    .note_reported_window_exhaustion(observed_at_ms)
                {
                    return None;
                }
                passive.dirty = true;
                passive.force_persist = true;
                Some(project(&passive.snapshot))
            }
        }
    }
}

struct AvailabilityRefresh {
    enabled: bool,
    health: CandidateHealth,
    health_update: HealthUpdate,
}

enum HealthUpdate {
    Authoritative,
    Refresh(Option<AccountHealthRecovery>),
}

impl GatewayRuntime {
    pub(crate) fn observe_codex_quota_headers(
        &self,
        candidate_id: &str,
        token_generation: Option<u64>,
        token_revision: Option<&crate::accounts::TokenDispatchRevision>,
        status: StatusCode,
        headers: &HeaderMap,
        observed_at_ms: u64,
    ) -> bool {
        // SIWC has no documented private Codex quota ledger/header contract.
        if self.is_siwc_account(candidate_id)
            || !(status.is_success()
                || status == StatusCode::SWITCHING_PROTOCOLS
                || status == StatusCode::TOO_MANY_REQUESTS)
        {
            return false;
        }
        self.with_current_account_observation(
            candidate_id,
            token_generation,
            token_revision,
            |_| {
                self.publish_account_quota(
                    candidate_id,
                    observed_at_ms,
                    AccountQuotaObservation::CodexHeaders(headers),
                    None,
                )
            },
        )
        .unwrap_or(false)
    }

    /// Publishes a complete quota refresh to both the passive header cache and
    /// the scheduler. Keeping the two views on one monotonic snapshot prevents
    /// a later response header merge from resurrecting stale quota or credits.
    pub(crate) fn sync_account_quota_snapshot(
        &self,
        candidate_id: &str,
        snapshot: &QuotaSnapshot,
        observed_at_ms: u64,
    ) -> bool {
        self.publish_account_quota(
            candidate_id,
            observed_at_ms,
            AccountQuotaObservation::Persisted(snapshot),
            None,
        )
    }

    /// Applies account policy and a complete refreshed quota snapshot while
    /// retaining the same passive-cache ordering as header observations.
    pub fn sync_account_availability_with_quota(
        &self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        snapshot: &QuotaSnapshot,
        observed_at_ms: u64,
    ) -> bool {
        self.sync_account_availability_with_quota_inner(
            candidate_id,
            enabled,
            health,
            snapshot,
            observed_at_ms,
            HealthUpdate::Authoritative,
        )
    }

    /// Preserve live auth/entitlement blocks unless this refresh recovered them.
    pub fn sync_account_refresh_availability_with_quota(
        &self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        snapshot: &QuotaSnapshot,
        observed_at_ms: u64,
        recovery: Option<AccountHealthRecovery>,
    ) -> bool {
        self.sync_account_availability_with_quota_inner(
            candidate_id,
            enabled,
            health,
            snapshot,
            observed_at_ms,
            HealthUpdate::Refresh(recovery),
        )
    }

    fn sync_account_availability_with_quota_inner(
        &self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        snapshot: &QuotaSnapshot,
        observed_at_ms: u64,
        health_update: HealthUpdate,
    ) -> bool {
        self.publish_account_quota(
            candidate_id,
            observed_at_ms,
            AccountQuotaObservation::Persisted(snapshot),
            Some(AvailabilityRefresh {
                enabled,
                health,
                health_update,
            }),
        )
    }

    fn publish_account_quota(
        &self,
        candidate_id: &str,
        observed_at_ms: u64,
        observation: AccountQuotaObservation<'_>,
        availability: Option<AvailabilityRefresh>,
    ) -> bool {
        if !self.account_state.executors.contains_key(candidate_id) {
            return false;
        }
        // Keep the snapshot and the scheduler update in the same lock order
        // so a concurrent refresh cannot publish an older view afterwards.
        let mut quotas = crate::poison::mutex(&self.account_state.passive_quotas);
        let Some(quota) = observation.apply(
            quotas.get_mut(candidate_id),
            observed_at_ms,
            self.quota_stale_after_ms,
        ) else {
            return false;
        };
        let updated = {
            let mut scheduler = self.lock_scheduler();
            if let Some(AvailabilityRefresh {
                enabled,
                mut health,
                health_update,
            }) = availability
            {
                if let HealthUpdate::Refresh(recovery) = health_update
                    && health.is_eligible()
                    && let Some(candidate) = scheduler.candidate(candidate_id)
                    && !candidate.health.is_eligible()
                    && !recovery.is_some_and(|state| state.clears(candidate.health))
                {
                    health = candidate.health;
                }
                scheduler.update_candidate_availability_with_quota_at(
                    candidate_id,
                    enabled,
                    health,
                    quota,
                )
            } else {
                scheduler.update_candidate_quota_at(candidate_id, quota)
            }
        };
        drop(quotas);
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }

    pub(crate) fn take_passive_quota_snapshot(
        &self,
        candidate_id: &str,
        now_ms: u64,
    ) -> Option<QuotaSnapshot> {
        let mut quotas = crate::poison::mutex(&self.account_state.passive_quotas);
        let passive_quota_state = quotas.get_mut(candidate_id)?;
        if !passive_quota_state.dirty
            || (!passive_quota_state.force_persist
                && now_ms.saturating_sub(passive_quota_state.last_persist_hint_ms)
                    < PASSIVE_QUOTA_PERSIST_DEBOUNCE_MS)
        {
            return None;
        }
        passive_quota_state.dirty = false;
        passive_quota_state.force_persist = false;
        passive_quota_state.last_persist_hint_ms = now_ms;
        Some(passive_quota_state.snapshot.clone())
    }

    fn with_current_account_observation<T>(
        &self,
        candidate_id: &str,
        token_generation: Option<u64>,
        token_revision: Option<&crate::accounts::TokenDispatchRevision>,
        observe: impl FnOnce(Option<AccountAuthState>) -> T,
    ) -> Option<T> {
        if let Some(account) = self.account_state.executors.get(candidate_id) {
            if !account.active.load(Ordering::Acquire) {
                return None;
            }
            if let Some(generation) = token_generation {
                return account.token_authority.with_usage_observation(
                    candidate_id,
                    generation,
                    token_revision?,
                    |state| observe(Some(state)),
                );
            }
            if account.agent_identity.read().ok()?.is_none() {
                return None;
            }
        }
        Some(observe(None))
    }

    pub(crate) fn apply_usage_event(
        &self,
        event: &UsageEvent,
        observed_at_ms: u64,
    ) -> Option<QuotaSnapshot> {
        let candidate_id = event.candidate_id.as_deref()?;
        self.with_current_account_observation(
            candidate_id,
            event.account_token_generation,
            event.account_token_revision.as_ref(),
            |auth_state| {
                self.apply_current_usage_event(event, observed_at_ms, auth_state);
                // Consuming a pending quota observation belongs to the same
                // credential fence as the state update, not a later old event.
                if event.quota_snapshot.is_none() {
                    self.take_passive_quota_snapshot(candidate_id, observed_at_ms)
                } else {
                    None
                }
            },
        )
        .flatten()
    }

    fn apply_current_usage_event(
        &self,
        event: &UsageEvent,
        observed_at_ms: u64,
        auth_state: Option<AccountAuthState>,
    ) {
        let Some(candidate_id) = event.candidate_id.as_deref() else {
            return;
        };
        if let Some(snapshot) = event.quota_snapshot.as_ref() {
            self.sync_account_quota_snapshot(candidate_id, snapshot, observed_at_ms);
        }
        if auth_state.is_some_and(|state| state.requires_fresh_login()) {
            return;
        }
        if event.success {
            self.set_candidate_health(candidate_id, CandidateHealth::Healthy);
            return;
        }
        if event.is_basis_points_transport_failure() || self.is_siwc_account(candidate_id) {
            // SIWC admission failures do not prove revoked credentials or a spent plan.
            return;
        }

        let category = event.error_category.as_deref().unwrap_or_default();
        let model_id = if category == error_codes::IMAGE_GENERATION_NOT_ENABLED {
            event.requested_model.as_deref()
        } else {
            event
                .resolved_model
                .as_deref()
                .or(event.requested_model.as_deref())
        }
        .unwrap_or("*");
        // A direct API source may advertise a model while its upstream is
        // being replaced or temporarily unable to serve it. The request path
        // already applies a model-scoped cooldown for that failure; turning it
        // into a permanent capability block makes every later retry look like
        // there is no route at all. Native account capabilities are stable
        // enough to retain the explicit block until their catalog is refreshed.
        if event.account_id.is_some() && super::models::is_model_capability_failure(category) {
            self.block_candidate_capability(candidate_id, model_id);
            return;
        }
        if event.account_id.is_none() {
            return;
        }

        match category {
            // A bare rejection is not a complete quota snapshot. Do not invent
            // windows or a permanent limit. An already-open primary window is
            // zeroed so rotation stops using the stale remainder. The secondary
            // window stays untouched: a false weekly zero can spend a reset credit.
            error_codes::UPSTREAM_QUOTA_EXHAUSTED => {
                if event.quota_snapshot.is_none() {
                    self.publish_account_quota(
                        candidate_id,
                        observed_at_ms,
                        AccountQuotaObservation::ReportedPrimaryExhaustion,
                        None,
                    );
                }
            }
            error_codes::UPSTREAM_UNAUTHORIZED | error_codes::ACCOUNT_AUTH => {
                self.set_candidate_health(candidate_id, CandidateHealth::ReauthRequired);
            }
            error_codes::UPSTREAM_ACCOUNT_DISABLED => {
                self.set_candidate_health(candidate_id, CandidateHealth::Blocked);
            }
            error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED => {
                self.set_candidate_health(candidate_id, CandidateHealth::Checkpoint);
            }
            _ => {}
        }
    }
}

/// Merge a persisted refresh into the passive in-memory snapshot without
/// allowing an older in-flight observation to win. A dirty snapshot with the
/// same timestamp is retained because it may contain response headers that
/// have not reached durable storage yet.
fn reconcile_passive_quota_snapshot(
    passive_quota_state: &mut PassiveQuotaState,
    incoming: &QuotaSnapshot,
    observed_at_ms: u64,
) {
    let incoming_at = incoming.updated_at_ms.unwrap_or(observed_at_ms);
    let current_at = passive_quota_state
        .snapshot
        .updated_at_ms
        .unwrap_or_default();
    let incoming_wins = match (
        incoming.updated_at_ms,
        passive_quota_state.snapshot.updated_at_ms,
    ) {
        (Some(incoming_at), Some(current_at)) if incoming_at < current_at => false,
        (Some(incoming_at), Some(current_at)) if incoming_at == current_at => {
            !passive_quota_state.dirty
        }
        (None, Some(_)) => false,
        _ => incoming_at >= current_at,
    };
    let changed = passive_quota_state
        .snapshot
        .merge_observation_with_preference(incoming, incoming_wins);
    if incoming_wins {
        passive_quota_state.dirty = passive_quota_state.snapshot != *incoming;
        passive_quota_state.force_persist &= passive_quota_state.dirty;
        if !passive_quota_state.dirty {
            passive_quota_state.last_persist_hint_ms =
                incoming.updated_at_ms.unwrap_or(observed_at_ms);
        }
    } else if changed {
        passive_quota_state.dirty = true;
    }
}
