use super::super::{AccountRoutingBlockReason, AccountSummary, OperationalStatus, SourceSummary};
use super::RuntimeMemberIndex;
use super::runtime_members::MemberRuntime;
use crate::{PoolMemberKind, PoolRoutingPolicy, RotationPreset};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Model-independent presentation. Exact next admission remains scoped to
/// request routes and affinity, represented separately by runtime snapshots.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolRotationView {
    #[serde(default)]
    pub inventory_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_requests: Option<usize>,
    pub preset: Option<RotationPreset>,
    pub member_order: Vec<String>,
    #[serde(default)]
    pub member_statuses: BTreeMap<String, OperationalStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_order: Vec<PoolMemberRecovery>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolMemberRecovery {
    pub member_key: String,
    pub at_ms: u64,
}

#[derive(Clone, Eq, PartialEq)]
struct DisplayMember {
    kind: PoolMemberKind,
    id: String,
    status: OperationalStatus,
    runtime_recoverable: bool,
    can_forecast: bool,
}

/// Compact inventory captured by a full snapshot. Activity refreshes reuse it
/// without reading credentials, catalogs, usage ledgers or account metadata.
#[derive(Clone, Eq, PartialEq)]
pub struct PoolRotationProjection {
    policy: PoolRoutingPolicy,
    members: Vec<DisplayMember>,
}

impl PoolRotationProjection {
    pub fn new(
        policy: &PoolRoutingPolicy,
        sources: &[SourceSummary],
        accounts: &[AccountSummary],
    ) -> Self {
        let accounts: BTreeMap<_, _> = accounts
            .iter()
            .map(|member| (member.id.as_str(), member))
            .collect();
        let sources: BTreeMap<_, _> = sources
            .iter()
            .map(|member| (member.id.as_str(), member))
            .collect();
        let members = policy
            .members
            .iter()
            .filter_map(|member| {
                let (status, runtime_recoverable, can_forecast) = match member.kind {
                    PoolMemberKind::Account => {
                        let account = accounts
                            .get(member.id.as_str())
                            .filter(|account| account.in_pool && !account.route_inactive)?;
                        let can_recover = super::account_candidate_enabled(
                            account.enabled,
                            account.routing_block_reason,
                        ) && !account.draining
                            && account.secret_available
                            && account.proxy_available
                            && !account.recovery_required
                            && account.operational_status != OperationalStatus::Disabled
                            && account.last_error_code.as_deref() != Some("siwc_plan_use_disabled");
                        // The retry clock can refer to a window that is not exhausted.
                        let unscoped_limit = account.routing_block_reason
                            == Some(AccountRoutingBlockReason::QuotaExhausted)
                            && account.quota.limit_reached
                            && account.quota.standard_remaining_basis_points() != Some(0);
                        (
                            account.operational_status,
                            can_recover && account.routing_block_reason.is_none(),
                            can_recover && !unscoped_limit,
                        )
                    }
                    PoolMemberKind::Source => {
                        let source = sources
                            .get(member.id.as_str())
                            .filter(|source| source.in_pool)?;
                        let can_forecast = source.enabled
                            && !source.draining
                            && source.secret_available
                            && source.operational_status != OperationalStatus::Disabled;
                        (source.operational_status, can_forecast, can_forecast)
                    }
                };
                Some(DisplayMember {
                    kind: member.kind,
                    id: member.id.clone(),
                    status,
                    runtime_recoverable,
                    can_forecast,
                })
            })
            .collect();
        Self {
            policy: policy.clone(),
            members,
        }
    }

    pub fn view(&self, runtime_members: &RuntimeMemberIndex<'_>) -> PoolRotationView {
        let mut rows = Vec::new();
        let mut member_statuses = BTreeMap::new();
        for (saved_rank, member) in self.members.iter().enumerate() {
            let key = member.kind.member_key(&member.id);
            let runtime = runtime_members.member(member.kind, &member.id);
            let waiting = runtime.is_some_and(MemberRuntime::waiting);
            let status = match runtime {
                Some(routes) if member.runtime_recoverable => OperationalStatus::Rotation
                    .with_runtime_available(Some(routes.operational()), routes.quota_wait),
                _ => member.status,
            };
            member_statuses.insert(key.clone(), status);
            let status_rank = match status {
                OperationalStatus::Rotation if waiting => 1,
                OperationalStatus::Rotation => 0,
                OperationalStatus::QuotaWait => 1,
                OperationalStatus::Unavailable if waiting && member.can_forecast => 1,
                OperationalStatus::Unavailable => 2,
                OperationalStatus::Disabled => 3,
            };
            let runtime_rank = runtime.map_or(usize::MAX, |routes| routes.first_rank);
            let recovery_at_ms = runtime
                .filter(|_| member.can_forecast && status_rank == 1)
                .and_then(MemberRuntime::recovery_at_ms);
            rows.push((
                (
                    status_rank,
                    recovery_at_ms.unwrap_or(u64::MAX),
                    runtime_rank,
                    saved_rank,
                ),
                runtime.is_some_and(|routes| routes.active),
                key,
                recovery_at_ms,
            ));
        }
        rows.sort_unstable_by_key(|(rank, ..)| *rank);
        let mut member_order = Vec::with_capacity(rows.len());
        let mut idle = Vec::new();
        let mut recovery_order = Vec::new();
        for (_, active, key, recovery_at_ms) in rows {
            if let Some(at_ms) = recovery_at_ms {
                recovery_order.push(PoolMemberRecovery {
                    member_key: key.clone(),
                    at_ms,
                });
            }
            if active {
                member_order.push(key);
            } else {
                idle.push(key);
            }
        }
        member_order.append(&mut idle);
        PoolRotationView {
            inventory_revision: 0,
            queued_requests: None,
            preset: self.policy.rotation_preset(),
            member_order,
            member_statuses,
            recovery_order,
        }
    }
}
