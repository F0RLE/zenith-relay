use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveModelRuntime {
    pub model: String,
    pub request_count: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRetryRuntime {
    pub model: String,
    pub retry_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateResourceHeadroom {
    pub quota_remaining_basis_points: Option<u64>,
    pub provider_credits_micro_units: Option<u64>,
    pub provider_credits_unlimited: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateRuntimeSnapshot {
    pub candidate_id: String,
    /// Physical owner of this route, including its member kind.
    #[serde(default)]
    pub member_key: String,
    /// Current physical admission window; existing work may still be draining.
    #[serde(default)]
    pub dispatch_slots: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub minute_wait: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runtime_wait: bool,
    #[serde(skip)]
    pub affinity_work: u32,
    /// Position in this snapshot, including when routes disagree on a next turn.
    #[serde(skip)]
    pub display_rank: usize,
    pub kind: CandidateKind,
    pub available: bool,
    /// All usable routes are waiting for quota or a provider rate limit.
    #[serde(default)]
    pub quota_wait: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked_quota_wait: bool,
    /// A payment refusal, not a timed rate or subscription quota limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub balance_wait: bool,
    /// Admission is waiting for a physical capacity or recovery lease.
    #[serde(default)]
    pub capacity_wait: bool,
    /// True only when fresh text routes agree on the same physical member.
    #[serde(default)]
    pub next_for_new_request: bool,
    /// Common fallback preference across fresh text routes, not future dispatches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_rank: Option<usize>,
    /// Fresh resource evidence from admission, not a model-independent queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_headroom: Option<CandidateResourceHeadroom>,
    #[serde(default)]
    pub activity_revision: u64,
    #[serde(default)]
    pub runtime_id: u64,
    pub in_flight: u32,
    #[serde(default)]
    pub active_request_count: u32,
    #[serde(default)]
    pub active_models: Vec<ActiveModelRuntime>,
    /// Model-scoped cooldowns that are still active. The aggregate retry
    /// deadline remains useful for global cooldowns.
    #[serde(default)]
    pub model_retries: Vec<ModelRetryRuntime>,
    /// Every model in this route's configured scope has a timed retry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_models_have_retry: bool,
    pub last_used_at_ms: Option<u64>,
    pub next_retry_at_ms: Option<u64>,
    /// Input to the member-level display projection, not a scheduler wakeup.
    #[serde(skip)]
    pub(crate) recovery_at_ms: Option<u64>,
    pub half_open: bool,
    pub dispatches: u64,
}

/// Point-in-time status for one model, not a grant or a scheduler reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelReadiness {
    Ready,
    Quota,
    Retry,
    Busy,
    Unavailable,
}

impl CandidateRuntimeSnapshot {
    pub fn model_readiness(&self, model_key: &str, now_ms: u64) -> ModelReadiness {
        if !self.available && self.quota_wait {
            ModelReadiness::Quota
        } else if self.model_retries.iter().any(|retry| {
            retry.retry_at_ms > now_ms && crate::model_id_key(&retry.model) == model_key
        }) {
            ModelReadiness::Retry
        } else if self.available {
            ModelReadiness::Ready
        } else if self.capacity_wait {
            ModelReadiness::Busy
        } else {
            ModelReadiness::Unavailable
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    ResponseAffinity,
    PromptCacheAffinity,
    OnlyEligible,
    RoutingTier,
    SourceRole,
    ParallelLoad,
    SourceLoad,
    PoolPolicy,
    QuotaHeadroom,
    ProviderCredits,
    SubscriptionExpiry,
    SubscriptionPlan,
    ResourcePace,
    Stability,
    PurchaseCost,
    ManualPriority,
    FairRotation,
    RecoveryProbe,
    /// Legacy name for a recovery selection, not proof of a second send.
    FallbackAttempt,
    StableTieBreak,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryProbe {
    Circuit,
    SiwcInternalClose,
}

/// Relationship to the preceding physical send of the same request.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptTransition {
    RouteSwitch,
    SameRouteRetry,
    DiscoveryFollowup,
}

/// Closed categories only: no source label, URL, subject or arbitrary fields.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMethod {
    CompatibleSource,
    ApiKey,
    SubscriptionKey,
    ServiceAccount,
    DeviceAuthorization,
    OAuthAccount,
    Codex,
    Siwc,
    ExcelBps,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingDiagnostics {
    pub reason: SelectionReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_probe: Option<RecoveryProbe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_transition: Option<AttemptTransition>,
    pub eligible_candidates: u32,
    pub quota_remaining_basis_points: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector: Option<crate::providers::keys::KeyConnector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_method: Option<ConnectionMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_origin: Option<crate::quota::QuotaOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_freshness: Option<crate::quota::QuotaFreshness>,
    pub in_flight_before: u32,
    pub dispatches_before: u64,
    /// Safe endpoint classification populated once the executor has resolved
    /// the actual upstream route.  It intentionally contains no host, query,
    /// credential, or provider response data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_kind: Option<String>,
    /// Upstream's declaration, not independently verified model identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_response_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<crate::usage::ImageDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<crate::usage::TransportDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_context: Option<crate::usage::CacheContextDiagnostics>,
    /// Admission evidence only, not a provider cache-hit or cache-miss verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_affinity: Option<super::super::rotation::CacheAffinityDiagnostics>,
    /// The executor's actual disposition, never inferred from HTTP status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_outcome: Option<AttemptOutcome>,
    /// Logical execution timing; the event's latency/TTFT still describe its send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_timing: Option<RequestTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_latency: Option<super::super::rotation::RouteLatencyDiagnostics>,
    /// Explicit normalized provider deadline; local recovery delays stay separate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_backoff: Option<super::super::ProviderBackoff>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestTiming {
    pub duration_ms: u64,
    pub ttft_ms: Option<u64>,
    /// A request-loop finalization, not another physical attempt or quota observation.
    pub projection_only: bool,
    /// Observed local waits, cumulative across retries and transport handoffs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<super::super::rotation::RequestWaitDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phases: Option<RequestTimingPhases>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestTimingPhases {
    pub pre_attempt_ms: u64,
    /// Wall time from the first executor start to this executor start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_attempts_ms: Option<u64>,
    pub post_attempt_ms: Option<u64>,
    pub upstream_ttft_ms: Option<u64>,
    pub client_first_output_ms: Option<u64>,
    pub after_client_ready_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_read_and_parse_ms: Option<u64>,
    #[serde(
        default,
        alias = "basisPointsAccessRefreshMs",
        skip_serializing_if = "Option::is_none"
    )]
    pub bps_access_refresh_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_context_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_selection_ms: Option<u64>,
    /// Both observations are included in candidate_selection_ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_compatibility_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_reservation_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_reservation: Option<Box<crate::usage::RouteReservationDiagnostics>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_preparation_ms: Option<u64>,
}

impl RequestTimingPhases {
    /// Latest executor start relative to request ingress. Older observations
    /// stored this offset directly in `pre_attempt_ms`.
    pub fn executor_offset_ms(&self) -> Option<u64> {
        self.pre_attempt_ms
            .checked_add(self.prior_attempts_ms.unwrap_or(0))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    Completed,
    ToolDiscovery,
    RetrySelection,
    RetryRepair,
    RetryAuthorization,
    ReturnedFailure,
    ExecutionUncertain,
    ClientDisconnected,
}

impl PoolScheduler {
    pub fn runtime_order(&self, now_ms: u64) -> Vec<CandidateRuntimeSnapshot> {
        self.runtime_order_for(
            &CandidateScope::default(),
            &crate::ModelRules::default(),
            &WireApi::ALL_NATIVE,
            now_ms,
        )
    }

    pub(crate) fn runtime_order_for(
        &self,
        scope: &CandidateScope,
        models: &crate::ModelRules,
        protocols: &[WireApi],
        now_ms: u64,
    ) -> Vec<CandidateRuntimeSnapshot> {
        self.clone()
            .into_runtime_order(scope, |model| models.allows(model), protocols, now_ms)
    }

    /// Status-only consumers need the same gates as the cards, but never
    /// simulate a queue of subsequent requests.
    pub(crate) fn into_runtime_statuses(
        mut self,
        scope: &CandidateScope,
        allows_model: impl Fn(&str) -> bool,
        protocols: &[WireApi],
        now_ms: u64,
    ) -> Vec<CandidateRuntimeSnapshot> {
        self.sync_all_rotation_candidates();
        self.runtime_statuses(scope, &allows_model, protocols, now_ms)
    }

    fn runtime_statuses(
        &self,
        scope: &CandidateScope,
        allows_model: &impl Fn(&str) -> bool,
        protocols: &[WireApi],
        now_ms: u64,
    ) -> Vec<CandidateRuntimeSnapshot> {
        let mut supply = BTreeMap::new();
        self.candidates
            .values()
            .map(|candidate| {
                let mut available = false;
                let mut quota_wait = false;
                let mut balance_wait_models = 0;
                let mut linked_quota_wait = false;
                let mut capacity_wait = false;
                let mut half_open = false;
                let mut retries = BTreeMap::<String, u64>::new();
                let mut scoped_models = 0;
                let linked_quota_wait_reference =
                    self.rotation.active_linked_quota_wait(&candidate.id, now_ms);
                let mut recovery_at_ms: Option<u64> = None;
                for model in &candidate.models {
                    if !allows_model(model)
                        || !self.rotation_visible(candidate, model, protocols, scope)
                        || supply.entry(model).or_insert_with(|| {
                            self.allowed_supply(model, protocols, scope, now_ms)
                        }).is_some_and(|kind| kind != candidate.supply_class())
                    {
                        continue;
                    }
                    scoped_models += 1;
                    let operation = Self::model_operation(model);
                    let candidate_request = self.rotation_request(
                        None,
                        Some(&candidate.id),
                        model,
                        operation,
                        BTreeSet::from([candidate.id.clone()]),
                    );
                    let circuit = self
                        .rotation
                        .circuit(&candidate.id, &candidate_request.route_key);
                    half_open |= circuit.state == super::super::rotation::CircuitState::HalfOpen;
                    match self.rotation.candidate_availability(
                        &candidate_request,
                        &candidate.id,
                        now_ms,
                    ) {
                        super::super::rotation::CandidateAvailability::Ready { .. } => {
                            let lane_ready = self.lane_allows(candidate, operation.into());
                            available |= lane_ready;
                            capacity_wait |= !lane_ready;
                        }
                        super::super::rotation::CandidateAvailability::Busy(_) => {
                            capacity_wait = true;
                        }
                        super::super::rotation::CandidateAvailability::WaitUntil {
                            at_ms,
                            reason,
                        } => {
                            balance_wait_models += usize::from(
                                self.cooldown_reason_for(&candidate.id, model, now_ms)
                                    .is_payment(),
                            );
                            // A longer local cooldown can win the wake-up race
                            // without invalidating a confirmed shared zero.
                            let linked = linked_quota_wait_reference.is_some()
                                || reason == super::super::rotation::CandidateBlockReason::LinkedQuotaExhausted;
                            linked_quota_wait |= linked;
                            quota_wait |= linked || reason
                                == super::super::rotation::CandidateBlockReason::QuotaExhausted
                                || (reason
                                    == super::super::rotation::CandidateBlockReason::RateLimited
                                    && self.cooldown_reason_for(&candidate.id, model, now_ms)
                                        == CooldownReason::QuotaExhausted);
                            retries
                                .entry(model.clone())
                                .and_modify(|at| *at = (*at).max(at_ms))
                                .or_insert(at_ms);
                            let recovery = match linked_quota_wait_reference {
                                // Expiring link evidence only schedules a recheck.
                                Some(reference) => {
                                    reference.expected_reset_at_ms.map(|reset| at_ms.max(reset))
                                }
                                None => Some(at_ms),
                            };
                            if let Some(at) = recovery {
                                recovery_at_ms = Some(recovery_at_ms.map_or(at, |first| first.min(at)));
                            }
                        }
                        super::super::rotation::CandidateAvailability::Blocked(
                            super::super::rotation::CandidateBlockReason::QuotaExhausted
                            | super::super::rotation::CandidateBlockReason::AccountQuotaLimit,
                        ) => quota_wait = true,
                        _ => {}
                    }
                }
                let mut model_retries = retries
                    .into_iter()
                    .map(|(model, retry_at_ms)| ModelRetryRuntime { model, retry_at_ms })
                    .collect::<Vec<_>>();
                model_retries.sort_by_key(|retry| retry.retry_at_ms);
                let provider_credits = self.rotation.fresh_provider_credits(&candidate.id, now_ms);
                let member_key = members::member_key(candidate);
                let capacity_key = self.capacity_key(candidate);
                CandidateRuntimeSnapshot {
                    candidate_id: candidate.id.clone(),
                    selection_rank: None,
                    dispatch_slots: self.rotation.dispatch_slots(&capacity_key, now_ms),
                    minute_wait: !available && self.rotation.minute_limited(&candidate.id, now_ms),
                    runtime_wait: !available && capacity_wait && self.rotation.runtime_capacity_full(),
                    affinity_work: self.rotation.recent_affinity_work(&capacity_key, now_ms),
                    display_rank: 0,
                    member_key,
                    kind: candidate.kind,
                    available,
                    quota_wait: quota_wait && !available,
                    linked_quota_wait: linked_quota_wait && !available,
                    balance_wait: !available && scoped_models > 0 && balance_wait_models == scoped_models,
                    capacity_wait: capacity_wait && !available,
                    next_for_new_request: false,
                    resource_headroom: Some(CandidateResourceHeadroom {
                        quota_remaining_basis_points: self
                            .rotation
                            .fresh_quota_remaining(&candidate.id, now_ms),
                        provider_credits_micro_units: provider_credits
                            .filter(|_| !candidate.provider_credits_unlimited),
                        provider_credits_unlimited: provider_credits.is_some()
                            && candidate.provider_credits_unlimited,
                    }),
                    activity_revision: 0,
                    runtime_id: 0,
                    in_flight: self.in_flight_count(&candidate.id, InFlightLane::Text),
                    active_request_count: self.active_request_count(&candidate.id),
                    active_models: self.active_models_for(&candidate.id),
                    next_retry_at_ms: model_retries.first().map(|retry| retry.retry_at_ms),
                    recovery_at_ms: if available || capacity_wait { None } else { recovery_at_ms },
                    all_models_have_retry: scoped_models > 0 && model_retries.len() == scoped_models,
                    model_retries,
                    last_used_at_ms: candidate.last_used_at,
                    half_open,
                    dispatches: self.dispatch_count(&candidate.id, InFlightLane::Text),
                }
            })
            .collect()
    }

    /// Own a cloned scheduler so the live lock can be released before preview.
    /// Preview must not advance credits, circuits, or recovery on the scheduler
    /// that is serving requests.
    pub(crate) fn into_runtime_order(
        mut self,
        scope: &CandidateScope,
        allows_model: impl Fn(&str) -> bool,
        protocols: &[WireApi],
        now_ms: u64,
    ) -> Vec<CandidateRuntimeSnapshot> {
        self.sync_all_rotation_candidates();
        let mut snapshots = self.runtime_statuses(scope, &allows_model, protocols, now_ms);
        let selection_order = self.preview_selection_order(scope, &allows_model, protocols, now_ms);
        let selection_ranks = selection_order
            .iter()
            .enumerate()
            .map(|(rank, id)| (members::member_key(&self.candidates[id]), rank))
            .collect::<BTreeMap<_, _>>();
        for row in &mut snapshots {
            row.selection_rank = selection_ranks.get(&row.member_key).copied();
            row.next_for_new_request = selection_order.first() == Some(&row.candidate_id);
        }
        let automatic = self
            .pool_routing
            .as_ref()
            .is_none_or(|policy| policy.mode.is_adaptive());
        // If models disagree on the next member, a missing reading is
        // not a zero. Keep the saved order for otherwise unranked peers.
        let neutral_order = self.rotation.mode() == RotationMode::Automatic
            && snapshots.iter().any(|row| {
                row.available
                    && row.selection_rank.is_none()
                    && self.rotation.unmeasured(&row.candidate_id, now_ms)
            });
        snapshots.sort_by_cached_key(|snapshot| {
            let compare_resources =
                automatic && (!neutral_order || snapshot.selection_rank.is_some());
            let resources = snapshot.resource_headroom.as_ref();
            let quota = resources
                .and_then(|headroom| headroom.quota_remaining_basis_points)
                .unwrap_or_default();
            let credits = resources.map_or(0, |headroom| {
                if headroom.provider_credits_unlimited {
                    u64::MAX
                } else {
                    headroom.provider_credits_micro_units.unwrap_or_default()
                }
            });
            (
                !snapshot.active_request_count.gt(&0),
                !snapshot.available,
                snapshot.selection_rank.unwrap_or(usize::MAX),
                if compare_resources {
                    self.rotation
                        .expiry_priority_key(&snapshot.candidate_id, now_ms)
                        .unwrap_or(u64::MAX)
                } else {
                    0
                },
                if automatic { snapshot.in_flight } else { 0 },
                std::cmp::Reverse(if compare_resources { quota } else { 0 }),
                std::cmp::Reverse(if compare_resources && quota == 0 {
                    credits
                } else {
                    0
                }),
                self.member_policy(&self.candidates[&snapshot.candidate_id])
                    .map_or(usize::MAX, |(rank, _)| rank),
                snapshot.candidate_id.clone(),
            )
        });
        for (rank, row) in snapshots.iter_mut().enumerate() {
            row.display_rank = rank;
        }
        snapshots
    }

    fn preview_selection_order(
        &mut self,
        scope: &CandidateScope,
        allows_model: &impl Fn(&str) -> bool,
        protocols: &[WireApi],
        now_ms: u64,
    ) -> Vec<String> {
        let routes = self
            .candidates
            .values()
            .flat_map(|candidate| {
                candidate
                    .models
                    .iter()
                    .filter(|model| {
                        !crate::runtime::is_image_model_id(model)
                            && allows_model(model)
                            && candidate.is_configured(model, protocols, scope)
                    })
                    .flat_map(|model| {
                        protocols
                            .iter()
                            .copied()
                            .filter(|protocol| {
                                if candidate.model_protocols.is_empty() {
                                    *protocol == candidate.protocol
                                } else {
                                    candidate.supports_protocol(model, &[*protocol])
                                }
                            })
                            .map(|protocol| (crate::model_id_key(model), protocol))
                    })
            })
            .collect::<BTreeSet<_>>();
        // The cloned snapshot is fixed: prepare admission once per route, but
        // only when reached. Divergent model routes often make the first rank
        // ambiguous, so do not prepare the rest of the catalog in that case.
        let mut previews = Vec::new();
        let mut order = Vec::new();
        loop {
            let mut selected_candidate_id: Option<String> = None;
            for (route_index, (model, protocol)) in routes.iter().enumerate() {
                if route_index == previews.len() {
                    let Some(mut request) = self.rotation_request_from_synced_state(
                        &SelectionRequest {
                            model,
                            allowed_protocols: &[*protocol],
                            scope,
                            tried: &HashSet::new(),
                            response_affinity_key: None,
                            prompt_affinity_key: None,
                            now_ms,
                        }
                        .into(),
                        RotationOperation::Text,
                    ) else {
                        return order;
                    };
                    self.retain_free_lanes(&mut request, drop);
                    previews.push(self.rotation.preview_route(request, now_ms));
                }
                let Some(selected) = previews[route_index].next(&self.rotation) else {
                    return order;
                };
                if selected_candidate_id.as_ref().is_some_and(|previous| {
                    members::identity(&self.candidates[previous])
                        != members::identity(&self.candidates[&selected])
                }) {
                    return order;
                }
                selected_candidate_id.get_or_insert(selected);
            }
            let Some(selected) = selected_candidate_id else {
                return order;
            };
            order.push(selected);
        }
    }
}
