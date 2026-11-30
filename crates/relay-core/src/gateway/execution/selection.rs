use super::super::now_ms;
use crate::WireApi;
use crate::runtime::{AdmissionRoute, AuthenticatedKey, GatewayRuntime};
use crate::scheduler::rotation::{RotationOperation, SharedRequestBudget};
use std::collections::HashSet;
use tokio::time::Instant;

/// One route and request budget for checks after a selection miss.
/// The execution driver still decides when to replay history or change transport.
pub(in crate::gateway) struct CandidateRecovery<'a> {
    pub(in crate::gateway) runtime: &'a GatewayRuntime,
    pub(in crate::gateway) key: &'a AuthenticatedKey,
    pub(in crate::gateway) resolved_model: &'a str,
    pub(in crate::gateway) protocols: &'a [WireApi],
    pub(in crate::gateway) operation: RotationOperation,
    pub(in crate::gateway) exclusions: &'a HashSet<String>,
    pub(in crate::gateway) budget: &'a SharedRequestBudget,
}

impl CandidateRecovery<'_> {
    pub(in crate::gateway) fn route<'a>(
        &'a self,
        tried: &'a HashSet<String>,
        response_affinity: Option<&'a str>,
    ) -> AdmissionRoute<'a> {
        AdmissionRoute {
            key: self.key,
            model: self.resolved_model,
            protocols: self.protocols,
            tried,
            response_affinity,
            operation: self.operation,
        }
    }

    pub(in crate::gateway) fn release_soft_affinity(
        &self,
        requires_owner: bool,
        affinity_key: &mut Option<String>,
    ) -> bool {
        !requires_owner
            && self.runtime.release_unroutable_response_affinity(
                self.key,
                affinity_key,
                self.resolved_model,
                self.protocols,
                self.exclusions,
                now_ms(),
            )
    }

    /// Check model and protocol support independently of the key's pool scope.
    pub(in crate::gateway) fn owner_lacks_model(&self, affinity_key: Option<&str>) -> bool {
        affinity_key.is_some_and(|key| {
            self.runtime.response_affinity_owner_supports_model(
                key,
                self.resolved_model,
                self.protocols,
                now_ms(),
            ) == Some(false)
        })
    }

    pub(in crate::gateway) fn owner_lacks_route(&self, affinity_key: Option<&str>) -> bool {
        self.runtime.response_affinity_owner_lacks_route(
            self.key,
            affinity_key,
            self.resolved_model,
            self.protocols,
            now_ms(),
        )
    }

    /// Only actionable recovery opens the bounded retry window.
    pub(in crate::gateway) async fn wait_for_recovery(
        &self,
        tried: &mut HashSet<String>,
        affinity_key: Option<&str>,
    ) -> bool {
        if !self.budget.can_dispatch()
            || self
                .runtime
                .recovery_retry_at(self.route(self.exclusions, affinity_key), now_ms())
                .is_none()
        {
            return false;
        }
        let deadline = self
            .budget
            .retry_wait_deadline(self.runtime.route_recovery_window_ms());
        self.wait_for_event(tried, affinity_key, Some(deadline))
            .await
    }

    pub(in crate::gateway) async fn wait_for_candidate_retry(
        &self,
        tried: &mut HashSet<String>,
        affinity_key: Option<&str>,
    ) -> bool {
        self.wait_for_event(tried, affinity_key, None).await
    }

    async fn wait_for_event(
        &self,
        tried: &mut HashSet<String>,
        affinity_key: Option<&str>,
        recovery_deadline: Option<Instant>,
    ) -> bool {
        let persistent = recovery_deadline.is_none();
        // Persistent waiting drops spent candidates even if the wait ends
        // without a new pass. A bounded recovery miss keeps them for the caller.
        if persistent {
            tried.clone_from(self.exclusions);
        }
        if !self
            .runtime
            .wait_for_recovery_event(
                self.route(self.exclusions, affinity_key),
                self.budget,
                recovery_deadline,
                persistent,
            )
            .await
        {
            return false;
        }
        if !persistent {
            tried.clone_from(self.exclusions);
        }
        self.budget.begin_recovery_pass();
        true
    }
}
