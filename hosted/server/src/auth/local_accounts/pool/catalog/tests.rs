use super::{
    super::{
        Pool,
        tests::{account, call, native_account},
    },
    *,
};
use crate::auth::local_accounts::store::{ModelOrder, fixture_store};
use serde_json::json;
use std::sync::{Arc, Mutex};
use zenith_relay_core::providers::chatgpt::OAuthClientKind;

#[test]
fn default_order_keeps_native_model_classes_without_guessing_a_publisher() {
    let expected = [
        "gpt-6.3-astra",
        "gpt-6.2-astra",
        "gpt-6-astra",
        "gpt-6.2-sol",
        "gpt-6.1-sol",
        "gpt-6-sol",
        "gpt-6.1-terra",
        "gpt-6-luna",
        "gpt-5.6-luna",
    ];
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut active = account(&store);
    active.operating.in_pool = true;
    active.operating.models = Some(expected.into_iter().rev().map(str::to_owned).collect());
    active.operating.member_rules.excluded_models =
        expected[..2].iter().map(ToString::to_string).collect();
    store.accounts.push(active);

    let metadata = ModelMetadataCatalog::empty();
    assert_eq!(
        items(&store, &metadata)
            .into_iter()
            .map(|item| item.model)
            .collect::<Vec<_>>(),
        expected
    );
    let member = serde_json::to_value(member_rules::view(
        &store,
        &store.accounts[0],
        &metadata,
        None,
    ))
    .unwrap();
    assert_eq!(
        member["items"],
        json!(
            expected
                .iter()
                .enumerate()
                .map(|(index, model)| json!({
                    "model": model, "publisher": null, "allowed": index >= 2,
                }))
                .collect::<Vec<_>>()
        )
    );
}

#[tokio::test]
async fn local_snapshot_uses_reference_identity_and_retains_legacy_anchors() {
    const FIRST: &str = "gpt-6.2-sol";
    const SECOND: &str = "gpt-6.2-astra";
    const OTHER: &str = "claude-sonnet-4.5";
    const UNCLASSIFIED: &str = "gpt-unclassified";
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut active = account(&store);
    active.operating.in_pool = true;
    active.operating.models = Some(
        [FIRST, SECOND, OTHER, "excluded*"]
            .map(str::to_owned)
            .into(),
    );
    let mut paused = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture",
        "http://excel.example.test:8080",
    );
    paused.operating.in_pool = true;
    paused.operating.enabled = false;
    paused.operating.models = Some(["GPT-6.2-SOL", UNCLASSIFIED].map(str::to_owned).into());
    let mut outside = account(&store);
    outside.operating.models = Some(vec!["gpt-outside".into()]);
    store.accounts = vec![active, paused, outside];
    let revision = Uuid::new_v4();
    store.model_order = ModelOrder {
        revision,
        sale_discounts: Default::default(),
        image_prices: Default::default(),
        models: vec![OTHER.into(), "GPT-6.2-SOL".into()],
        enabled_models: None,
        excluded_models: BTreeSet::from([FIRST.into()]),
    };
    assert!(migrate_access(&mut store));
    assert!(!migrate_access(&mut store));
    store.save(&store.accounts).unwrap();
    let build = |store| {
        let store = Arc::new(Mutex::new(store));
        Workspace {
            pool: Pool::new(store.clone()).unwrap(),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        }
    };
    let workspace = build(store);
    let view = snapshot(&workspace).unwrap();
    assert_eq!(view["revision"], json!(revision));
    assert_eq!(view["legacy_custom"], true);
    let rows = view["items"].as_array().unwrap();
    let row = |id: &str| rows.iter().find(|item| item["model"] == id).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        row(FIRST),
        &json!({
            "model": FIRST, "publisher": null, "members": 2, "enabled": false, "legacy_position": 2,
        })
    );
    assert_eq!(row(OTHER)["legacy_position"], 1);
    assert_eq!(row(OTHER)["enabled"], true);
    assert!(row(SECOND)["legacy_position"].is_null());
    assert!(row(UNCLASSIFIED)["publisher"].is_null());
    let reference = ModelMetadataCatalog::from_models_dev_json(
        r#"{"openai/gpt-6.2-sol":{"name":"Sol"},"anthropic/claude-sonnet-4.5":{"name":"Sonnet"}}"#,
    )
    .unwrap();
    assert_eq!(publisher(&reference, FIRST).as_deref(), Some("openai"));
    assert_eq!(publisher(&reference, OTHER).as_deref(), Some("anthropic"));
    assert_eq!(publisher(&reference, UNCLASSIFIED), None);
    drop(workspace);
    let reopened = build(fixture_store(root.path()));
    assert_eq!(snapshot(&reopened).unwrap(), view);
}

#[tokio::test]
async fn global_access_persists_without_resetting_member_rules() {
    const MODEL: &str = "gpt-fixture";
    const NEW: &str = "gpt-fixture-new";
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut active = account(&store);
    active.operating.in_pool = true;
    active.operating.models = Some(vec![MODEL.into()]);
    let mut excluded = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excluded",
        "http://excel.example.test:8080",
    );
    excluded.operating.in_pool = true;
    excluded.operating.models = Some(vec![MODEL.into()]);
    excluded
        .operating
        .member_rules
        .excluded_models
        .insert(MODEL.into());
    let excluded_id = excluded.id;
    store.accounts = vec![active, excluded];
    store.save(&store.accounts).unwrap();

    let build = |store| {
        let store = Arc::new(Mutex::new(store));
        Workspace {
            pool: Pool::new(store.clone()).unwrap(),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        }
    };
    let visible = |workspace: &Workspace| {
        workspace.pool.runtime().visible_models_for_secret(
            &workspace.pool.key,
            &[zenith_relay_core::WireApi::Responses],
            super::super::now_ms(),
        )
    };
    let workspace = build(store);
    assert!(visible(&workspace).is_empty());
    assert_eq!(snapshot(&workspace).unwrap()["items"][0]["enabled"], false);
    assert!(
        workspace
            .pool
            .member_statuses()
            .values()
            .any(|status| status.available)
    );
    assert!(
        workspace
            .pool
            .runtime()
            .candidate_runtime_order_for_key(super::super::POOL_KEY)
            .iter()
            .all(|status| !status.available && !status.next_for_new_request)
    );
    let revision = workspace.store.lock().unwrap().model_order.revision;
    let set = |workspace: &Workspace, expected_revision, enabled| {
        let input = ModelAccess {
            operation_id: None,
            expected_revision,
            models: vec!["GPT-FIXTURE".into()],
            enabled,
            image_price_micro_usd: None,
        };
        let keys = access_keys(&input)?;
        set_access(workspace, input, keys)
    };
    let on = set(&workspace, revision, true).unwrap();
    assert_ne!(on.revision, revision);
    assert!(on.enabled);
    assert_eq!(visible(&workspace), [MODEL]);
    assert_eq!(
        set(&workspace, revision, false).err().unwrap().status(),
        StatusCode::CONFLICT
    );
    {
        let mut store = workspace.store.lock().unwrap();
        store.accounts[0]
            .operating
            .models
            .as_mut()
            .unwrap()
            .push(NEW.into());
        store.save(&store.accounts).unwrap();
    }

    drop(workspace);
    let reopened = build(fixture_store(root.path()));
    assert_eq!(visible(&reopened), [MODEL]);
    let view = snapshot(&reopened).unwrap();
    assert_eq!(
        view["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["model"] == NEW)
            .unwrap()["enabled"],
        false
    );
    let off = set(&reopened, on.revision, false).unwrap();
    assert!(!off.enabled);
    assert!(visible(&reopened).is_empty());
    let (_, failure) = call(
        reopened.pool.router(),
        "/v1/responses",
        Some(&reopened.pool.key),
        Some(json!({ "model": MODEL, "input": "fixture" })),
    )
    .await;
    assert_eq!(failure["error"]["code"], "model_not_found");
    assert!(
        reopened
            .store
            .lock()
            .unwrap()
            .active_account(excluded_id)
            .unwrap()
            .operating
            .member_rules
            .excluded_models
            .contains(MODEL)
    );
}
