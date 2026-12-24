use super::*;
use crate::local_pool::{
    commands::state::build_local_runtime_state, models::synthetic_responses_source,
    state::DesktopState,
};
use zenith_relay_core::{
    PoolMemberKind, PoolRoutingMember, PoolRoutingMode, PoolRoutingPolicy,
    accounts::AccountRouteGroup,
};

fn legacy_policy() -> PoolRoutingPolicy {
    PoolRoutingPolicy {
        version: 1,
        supply: Default::default(),
        mode: PoolRoutingMode::Smart,
        conservative: false,
        members: Vec::new(),
    }
}

#[tokio::test]
async fn snapshot_rotation_uses_the_same_configured_inventory_as_startup() {
    let root = crate::files::test_temp_root("rotation-snapshot");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let selected = "snapshot-rotation-selected";
    let inactive = "snapshot-rotation-inactive";
    let mut source = synthetic_responses_source();
    source.id = selected.into();
    source.enabled = false;
    store.upsert_source(source).unwrap();
    store
        .replace_accounts(vec![account_record(selected), account_record(inactive)])
        .unwrap();

    let members = vec![
        PoolRoutingMember {
            kind: PoolMemberKind::Source,
            id: selected.into(),
            weight: 2,
            max_concurrency: 0,
            requests_per_minute: 0,
        },
        PoolRoutingMember {
            kind: PoolMemberKind::Account,
            id: selected.into(),
            weight: 7,
            max_concurrency: 3,
            requests_per_minute: 0,
        },
    ];
    let mut legacy = store.gateway().clone();
    legacy.account_routes = vec![AccountRouteGroup {
        account_ids: vec![selected.into(), inactive.into()],
        selected_account_id: selected.into(),
        notes_account_id: None,
    }];
    legacy.pool_routing = Some(PoolRoutingPolicy {
        version: 2,
        supply: Default::default(),
        mode: PoolRoutingMode::RoundRobin,
        conservative: false,
        members: members.clone(),
    });
    // Both legacy records still have inPool set; the group selects only one.
    store
        .database
        .replace_state_json(&[(STATE_GATEWAY, serialize_state(&legacy).unwrap())])
        .unwrap();
    drop(store);

    let state = DesktopState::open(root.clone()).unwrap();
    let saved = state
        .store()
        .unwrap()
        .gateway()
        .pool_routing
        .clone()
        .unwrap();
    let snapshot = build_local_runtime_state(&state).await.unwrap();
    assert_eq!(saved.version, 3);
    assert_eq!(saved.mode, PoolRoutingMode::RoundRobin);
    assert_eq!(saved.members, members);
    assert_eq!(snapshot.gateway.pool_routing, Some(saved));
    assert!(
        snapshot
            .accounts
            .iter()
            .any(|account| account.id == inactive && account.route_inactive)
    );
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn version_two_rotation_upgrades_safely_on_reopen() {
    let root = crate::files::test_temp_root("rotation-v2");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut gateway = store.gateway().clone();
    gateway.enabled = true;
    gateway.max_retry_candidates = 7;
    gateway.pool_routing = Some(PoolRoutingPolicy {
        version: 2,
        supply: Default::default(),
        mode: PoolRoutingMode::RoundRobin,
        conservative: false,
        members: Vec::new(),
    });
    store.replace_gateway(gateway).unwrap();
    drop(store);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    let policy = reopened.gateway().pool_routing.as_ref().unwrap();
    assert_eq!(policy.version, 3);
    assert_eq!(policy.mode, PoolRoutingMode::RoundRobin);
    assert!(reopened.gateway().enabled);
    assert_eq!(reopened.gateway().max_retry_candidates, 7);
    let saved: serde_json::Value = serde_json::from_str(
        &reopened
            .database
            .state_json(STATE_GATEWAY)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["poolRouting"]["version"], 3);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn startup_upgrades_old_gateway_settings_automatically_and_preserves_controls() {
    for enabled in [true, false] {
        for explicit in [true, false] {
            let root = crate::files::test_temp_root("rotation-upgrade");
            let mut store = LocalPoolStore::open(root.clone()).unwrap();
            let mut gateway = store.gateway().clone();
            gateway.enabled = enabled;
            gateway.pool_routing = explicit.then(legacy_policy);
            gateway.max_retry_candidates = 8;
            gateway.chatgpt_retry_until_available = true;
            store.replace_gateway(gateway).unwrap();
            let mut legacy_gateway = serde_json::to_value(store.gateway()).unwrap();
            legacy_gateway["cooldownAfterFailures"] = serde_json::json!(0);
            legacy_gateway["keepLastCandidateAvailable"] = serde_json::json!(false);
            legacy_gateway["routingStrategy"] = serde_json::json!("quota_highest");
            legacy_gateway["subscriptionPlanOrder"] = serde_json::json!(["not a valid\nplan"]);
            store
                .database
                .replace_state_json(&[(STATE_GATEWAY, legacy_gateway.to_string())])
                .unwrap();
            drop(store);
            for _ in 0..2 {
                let reopened = LocalPoolStore::open(root.clone()).unwrap();
                let current = reopened.gateway();
                assert_eq!(current.enabled, enabled);
                assert_eq!(current.max_retry_candidates, 8);
                assert!(current.chatgpt_retry_until_available);
                assert_eq!(
                    current.pool_routing.as_ref().unwrap().mode,
                    PoolRoutingMode::Automatic
                );
                assert!(current.pool_routing.as_ref().unwrap().is_current_rotation());
                let saved: serde_json::Value = serde_json::from_str(
                    &reopened
                        .database
                        .state_json(STATE_GATEWAY)
                        .unwrap()
                        .unwrap(),
                )
                .unwrap();
                for legacy_field in [
                    "cooldownAfterFailures",
                    "keepLastCandidateAvailable",
                    "routingStrategy",
                    "subscriptionPlanOrder",
                ] {
                    assert!(
                        saved.get(legacy_field).is_none(),
                        "obsolete {legacy_field} was reserialized"
                    );
                }
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn saved_in_order_alias_is_normalized_durably_without_changing_controls() {
    for version in 1..=3 {
        let root = crate::files::test_temp_root("rotation-mode-alias");
        let store = LocalPoolStore::open(root.clone()).unwrap();
        let mut expected = store.gateway().clone();
        expected.enabled = true;
        expected.max_retry_candidates = 7;
        expected.chatgpt_retry_until_available = true;
        expected.pool_routing.as_mut().unwrap().mode = PoolRoutingMode::RoundRobin;
        let mut saved = serde_json::to_value(&expected).unwrap();
        saved["poolRouting"]["version"] = serde_json::json!(version);
        saved["poolRouting"]["mode"] = serde_json::json!("in_order");
        store
            .database
            .replace_state_json(&[(STATE_GATEWAY, saved.to_string())])
            .unwrap();
        drop(store);
        for _ in 0..2 {
            let reopened = LocalPoolStore::open(root.clone()).unwrap();
            assert_eq!(reopened.gateway(), &expected);
            let saved: serde_json::Value = serde_json::from_str(
                &reopened
                    .database
                    .state_json(STATE_GATEWAY)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(saved["poolRouting"]["mode"], "round_robin");
            assert_eq!(saved["poolRouting"]["version"], 3);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn startup_cleans_old_scalars_from_saved_rotation_policy_without_changing_controls() {
    for enabled in [true, false] {
        let root = crate::files::test_temp_root("rotation-scalar-cleanup");
        let mut store = LocalPoolStore::open(root.clone()).unwrap();
        let mut gateway = store.gateway().clone();
        gateway.enabled = enabled;
        gateway.max_retry_candidates = 6;
        gateway.chatgpt_retry_until_available = true;
        gateway.pool_routing.as_mut().unwrap().mode = PoolRoutingMode::RoundRobin;
        store.replace_gateway(gateway.clone()).unwrap();

        let mut saved = serde_json::to_value(&gateway).unwrap();
        saved["cooldownAfterFailures"] = serde_json::json!(0);
        saved["keepLastCandidateAvailable"] = serde_json::json!(false);
        saved["routingStrategy"] = serde_json::json!("quota_highest");
        saved["subscriptionPlanOrder"] = serde_json::json!(["invalid\nplan"]);
        store
            .database
            .replace_state_json(&[(STATE_GATEWAY, saved.to_string())])
            .unwrap();
        drop(store);

        for _ in 0..2 {
            let reopened = LocalPoolStore::open(root.clone()).unwrap();
            assert_eq!(reopened.gateway(), &gateway);
            assert_eq!(
                reopened.gateway().pool_routing.as_ref().unwrap().mode,
                PoolRoutingMode::RoundRobin
            );
            let saved: serde_json::Value = serde_json::from_str(
                &reopened
                    .database
                    .state_json(STATE_GATEWAY)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            for legacy_field in [
                "cooldownAfterFailures",
                "keepLastCandidateAvailable",
                "routingStrategy",
                "subscriptionPlanOrder",
            ] {
                assert!(
                    saved.get(legacy_field).is_none(),
                    "obsolete {legacy_field} was reserialized"
                );
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn old_json_without_policy_is_accepted_and_resolved_to_current_defaults() {
    let mut document = serde_json::to_value(GatewaySettings::default()).unwrap();
    document.as_object_mut().unwrap().remove("poolRouting");
    document["cooldownAfterFailures"] = serde_json::json!(7);
    document["keepLastCandidateAvailable"] = serde_json::json!(false);
    let gateway: GatewaySettings = serde_json::from_value(document).unwrap();
    assert!(gateway.pool_routing.is_none());
    assert!(gateway.pool_routing_for(&[], &[]).is_current_rotation());
}
