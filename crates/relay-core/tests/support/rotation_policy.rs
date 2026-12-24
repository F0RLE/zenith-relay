//! Explicit ordering and capacity for transport/ownership fixtures.
use super::*;
use zenith_relay_core::{
    CandidateKind, PoolMemberKind, PoolRoutingMember, PoolRoutingMode, PoolRoutingPolicy,
};

pub(super) fn set_order(gateway: &TestServer, ids: &[&str]) {
    configure(gateway, ids, PoolRoutingMode::RoundRobin, 0);
}

// A barrier that holds every response cannot teach the auto window to grow.
// Give each member room for the whole burst so balancing is still observable.
pub(super) fn allow_burst(gateway: &TestServer, ids: &[&str], requests: usize) {
    let slots = u32::try_from(requests).unwrap();
    configure(gateway, ids, PoolRoutingMode::Automatic, slots);
    for member in gateway.runtime.as_ref().unwrap().candidate_runtime_order() {
        assert_eq!(member.dispatch_slots, slots, "{}", member.candidate_id);
    }
}

fn configure(gateway: &TestServer, ids: &[&str], mode: PoolRoutingMode, max_concurrency: u32) {
    let runtime = gateway.runtime.as_ref().unwrap();
    let snapshots = runtime.candidate_runtime_order();
    let members = ids
        .iter()
        .map(|id| {
            let candidate = snapshots
                .iter()
                .find(|candidate| candidate.candidate_id == *id)
                .unwrap();
            PoolRoutingMember {
                id: (*id).into(),
                kind: match candidate.kind {
                    CandidateKind::OAuthAccount => PoolMemberKind::Account,
                    CandidateKind::ApiSource => PoolMemberKind::Source,
                },
                weight: 1,
                max_concurrency,
                requests_per_minute: 0,
            }
        })
        .collect();
    assert!(
        snapshots.iter().all(|candidate| ids.iter().any(|id| {
            candidate.candidate_id == *id || candidate.candidate_id.starts_with(&format!("{id}::"))
        })),
        "fixture order must include every physical member"
    );
    runtime
        .set_pool_routing_policy(
            PoolRoutingPolicy {
                mode,
                members,
                ..Default::default()
            },
            3,
        )
        .unwrap();
}
