use super::admission::AdmissionRequest;
use super::*;
use crate::scheduler::rotation::SharedRequestBudget;
use crate::{Selection, scheduler::CooldownReason};

mod capacity;
mod retry;
mod route;

impl GatewayRuntime {
    pub(crate) fn configured_executor_routes(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        protocols: &[WireApi],
        stream: bool,
    ) -> Vec<ExecutorRoute> {
        self.configured_executor_routes_unfiltered(key, model, protocols, stream)
            .into_iter()
            .filter(|route| {
                key.upstream_protocol.allows(
                    route
                        .adapter
                        .upstream_protocol(route.client_wire_api)
                        .wire_api(),
                )
            })
            .collect()
    }

    pub(crate) fn configured_executor_routes_unfiltered(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        protocols: &[WireApi],
        stream: bool,
    ) -> Vec<ExecutorRoute> {
        let scope = key.scope_snapshot();
        let candidate_ids = self
            .lock_scheduler()
            .candidates()
            .filter(|candidate| candidate.is_configured(model, protocols, &scope))
            .map(|candidate| candidate.id.clone())
            .collect::<Vec<_>>();
        candidate_ids
            .iter()
            .flat_map(|candidate_id| {
                // The snapshot above already checked route configuration. Actual
                // reservation and dispatch still check current permissions.
                self.executor_routes_for_configured_candidate(
                    candidate_id,
                    model,
                    protocols,
                    stream,
                )
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) async fn select_and_reserve(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        allowed_protocols: &[WireApi],
        tried: &HashSet<String>,
        affinity_keys: (Option<&str>, Option<&str>),
        now_ms: u64,
    ) -> Option<(Selection, CandidateLease)> {
        let budget = SharedRequestBudget::for_incoming_request(self.request_dispatch_budget());
        let (response_affinity_key, prompt_affinity_key) = affinity_keys;
        self.select_and_reserve_route(
            AdmissionRoute::text(key, model, allowed_protocols, tried, response_affinity_key),
            prompt_affinity_key,
            now_ms,
            &budget,
        )
        .await
    }

    pub(crate) fn automatic_response_owner_should_yield(
        &self,
        route: AdmissionRoute<'_>,
        affinity_key: &str,
        prompt: Option<&str>,
        budget: &SharedRequestBudget,
    ) -> bool {
        let mut request = AdmissionRequest::for_route(route, prompt, budget);
        request.attempted_members = budget.attempted_members();
        self.inspect_admission(
            &request,
            crate::unix_time_ms(),
            |scheduler, query, operation| {
                scheduler.response_owner_should_yield(affinity_key, query, operation)
            },
        )
    }
}
