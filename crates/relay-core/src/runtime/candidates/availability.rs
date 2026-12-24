use super::super::GatewayRuntime;
use crate::quota::AccountQuotaLimits;
use crate::{AccountSchedulingResources, CandidateHealth, CandidateQuota, CandidateQuotaState};

impl GatewayRuntime {
    pub fn invalidate_provider_quota(
        &self,
        source_id: &str,
        connector: crate::providers::keys::KeyConnector,
        read_started_ms: u64,
    ) -> bool {
        let changed =
            self.lock_scheduler()
                .invalidate_provider_quota(source_id, connector, read_started_ms);
        if changed {
            self.candidate_availability.notify_waiters();
        }
        changed
    }

    pub fn update_provider_quota(
        &self,
        source_id: &str,
        connector: crate::providers::keys::KeyConnector,
        quota: crate::quota::ProviderQuota,
    ) -> bool {
        let updated = self
            .lock_scheduler()
            .update_provider_quota(source_id, connector, quota);
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }

    /// A failed checkpoint must not expose an intermediate unblocked route
    /// between revoking the previous sample and adopting the new denials.
    pub fn reject_provider_quota_checkpoint(
        &self,
        source_id: &str,
        connector: crate::providers::keys::KeyConnector,
        quota: crate::quota::ProviderQuota,
    ) -> bool {
        let changed = self
            .lock_scheduler()
            .reject_provider_quota_checkpoint(source_id, connector, quota);
        if changed {
            self.candidate_availability.notify_waiters();
        }
        changed
    }

    pub fn set_account_quota_limits(&self, account_id: &str, limits: AccountQuotaLimits) {
        if self
            .lock_scheduler()
            .set_account_quota_limits(account_id, limits)
        {
            self.candidate_availability.notify_waiters();
        }
    }

    pub fn set_account_scheduling_resources(&self, mut resources: AccountSchedulingResources) {
        resources
            .quota_references
            .retain(|id, _| self.is_siwc_account(id));
        resources
            .linked_quota_limit_readers
            .retain(|id, _| self.is_siwc_account(id));
        resources
            .spend_deadlines
            .retain(|id, _| self.is_chatgpt_account(id));
        let wake = self
            .lock_scheduler()
            .set_account_scheduling_resources(resources);
        if wake {
            self.candidate_availability.notify_waiters();
        }
    }

    pub fn invalidate_account_quota_reference_source(&self, account_id: &str) {
        if self
            .lock_scheduler()
            .invalidate_quota_reference_source(account_id)
        {
            self.candidate_availability.notify_waiters();
        }
    }

    pub fn update_candidate_availability(
        &self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        quota: CandidateQuota,
    ) -> bool {
        let updated = self.lock_scheduler().update_candidate_availability(
            candidate_id,
            enabled,
            health,
            quota,
        );
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }

    pub fn update_candidate_availability_at(
        &self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        quota: CandidateQuota,
        quota_updated_at_ms: Option<u64>,
    ) -> bool {
        let updated = self.lock_scheduler().update_candidate_availability_at(
            candidate_id,
            enabled,
            health,
            quota,
            quota_updated_at_ms,
        );
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }

    /// Applies the complete refreshed account state without rebuilding the
    /// gateway. Quota windows and provider credits originate from one provider
    /// response and must reach the scheduler together.
    pub fn update_candidate_availability_with_quota_at(
        &self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        quota_state: CandidateQuotaState,
    ) -> bool {
        let updated = self
            .lock_scheduler()
            .update_candidate_availability_with_quota_at(
                candidate_id,
                enabled,
                health,
                quota_state,
            );
        if updated {
            self.candidate_availability.notify_waiters();
        }
        updated
    }
}
