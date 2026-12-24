use super::{customer_reader::Reader, owner_usage_cases::TAG, *};

const SIBLING: &str = "text-sibling";
const OTHER: &str = "gpt-unattributed";
const LATE: &str = "text-discovered";

async fn view(pool: &PgPool, tag: &[u8]) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.owner_model_display_order($1,$2)")
        .bind(ORIGIN)
        .bind(tag)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn update(pool: &PgPool, tag: &[u8], expected: &Value, order: &[&str]) -> Option<Value> {
    update_with_accounts(pool, tag, expected, order, &json!({})).await
}

async fn mixed_view(pool: &PgPool, tag: &[u8], accounts: &Value) -> Option<Value> {
    db::owner_model_display_order(pool, ORIGIN, tag, accounts)
        .await
        .unwrap()
}

async fn update_with_accounts(
    pool: &PgPool,
    tag: &[u8],
    expected: &Value,
    order: &[&str],
    accounts: &Value,
) -> Option<Value> {
    let ids = order.iter().copied().map(String::from).collect::<Vec<_>>();
    db::change_model_display_order(
        pool,
        ORIGIN,
        tag,
        expected["revision"].as_str().unwrap(),
        &ids,
        accounts.clone(),
    )
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn new_local_models_follow_desktop_catalog_positions_around_saved_rows() {
    use zenith_relay_core::model_metadata::ModelMetadataCatalog;

    let f = Fixture::new().await;
    let owner = owner_usage_cases::owner(&f).await;
    let metadata = ModelMetadataCatalog::empty();
    let previous = [
        "gpt-6.2-astra",
        "gpt-6-astra",
        "gpt-6.2-sol",
        "gpt-6.1-sol",
        "gpt-6-sol",
        "gpt-6.1-terra",
        "gpt-6-luna",
        "gpt-5.6-luna",
    ];
    let new = "gpt-6.3-astra";
    let mut accounts = json!({"revision": Uuid::new_v4(), "items": []});
    let rows = |ids: &[String]| {
        json!(
            ids.iter()
                .map(|id| json!({
                    "model": id, "publisher": "openai", "members": 1, "enabled": id != new
                }))
                .collect::<Vec<_>>()
        )
    };
    accounts["items"] = rows(&metadata.order_model_ids(previous));
    let initial = mixed_view(&owner, TAG, &accounts).await.unwrap();
    let mut desired = previous.to_vec();
    desired.push(MODEL);
    let saved = update_with_accounts(&owner, TAG, &initial, &desired, &accounts)
        .await
        .unwrap();
    assert_eq!(saved["has_custom_order"], true);

    let mut ids = previous.to_vec();
    ids.push(new);
    accounts["items"] = rows(&metadata.order_model_ids(&ids));
    let discovered = mixed_view(&owner, TAG, &accounts).await.unwrap();
    assert_eq!(
        order(&discovered["items"]),
        [&[new], desired.as_slice()].concat()
    );
    assert_eq!(
        discovered["items"][0]["local"],
        json!({"model":new,"members":1,"enabled":false,"only":true})
    );
    assert_eq!(
        update_with_accounts(&owner, TAG, &saved, &[], &accounts).await,
        Some(json!({"error": "conflict"}))
    );

    // A no-op must not pin a newly discovered row. Moving it to the raw
    // database tail, on the other hand, is a real change to the visible order.
    let same = order(&discovered["items"]);
    assert_eq!(
        update_with_accounts(&owner, TAG, &discovered, &same, &accounts).await,
        Some(discovered.clone())
    );
    let persisted: Vec<String> =
        sqlx::query_scalar("SELECT model_order FROM relay_hosted.model_display_layout")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(persisted, desired);
    desired.insert(previous.len(), new);
    let bottom = update_with_accounts(&owner, TAG, &discovered, &desired, &accounts)
        .await
        .unwrap();
    assert_eq!(order(&bottom["items"]), desired);
    assert_ne!(bottom["revision"], discovered["revision"]);
    assert_eq!(
        mixed_view(&owner, TAG, &accounts).await,
        Some(bottom.clone())
    );

    // An explicit move to the bottom wins, even when more siblings arrive.
    ids.swap(0, 3);
    let anchors = ids.iter().copied().map(String::from).collect::<Vec<_>>();
    desired = ids.clone();
    desired.push(MODEL);
    let manual = update_with_accounts(&owner, TAG, &bottom, &desired, &accounts)
        .await
        .unwrap();
    assert_eq!(order(&manual["items"]), desired);
    ids[0] = "GPT-6.1-SOL";
    ids.extend([
        "gpt-6.4-astra",
        "gpt-6.1-astra",
        "gpt-6.4-luna",
        "gpt-5-luna",
    ]);
    accounts["items"] = rows(&metadata.order_model_ids(&ids));
    let latest = mixed_view(&owner, TAG, &accounts).await.unwrap();
    let mut expected = metadata.merge_display_order(&ids, &anchors);
    expected.push(MODEL.to_owned());
    assert_eq!(order(&latest["items"]), expected);
    let reset = update_with_accounts(&owner, TAG, &latest, &[], &accounts)
        .await
        .unwrap();
    assert_eq!(order(&reset["items"])[1..], metadata.order_model_ids(&ids));

    // In automatic mode a refresh alone must place new releases, without
    // persisting a list of the versions that happened to exist at the time.
    let releases = [
        "gpt-8-orbit-mini",
        "gpt-6.9-astra",
        "gpt-7-sol",
        "gpt-7-orbit",
        "gpt-6.10-astra",
        "gpt-8-orbit",
        "gpt-6-sol",
    ];
    accounts["items"] = rows(&metadata.order_model_ids(releases));
    let refreshed = mixed_view(&owner, TAG, &accounts).await.unwrap();
    assert_eq!(refreshed["has_custom_order"], false);
    assert_eq!(
        order(&refreshed["items"]),
        [
            MODEL,
            "gpt-6.10-astra",
            "gpt-6.9-astra",
            "gpt-7-sol",
            "gpt-6-sol",
            "gpt-8-orbit",
            "gpt-8-orbit-mini",
            "gpt-7-orbit",
        ]
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn mixed_catalog_order_preserves_local_publisher_positions_when_paid_models_join() {
    const LOCAL: &str = "local-anthropic";
    const SHARED_LOCAL: &str = "FIXTURE-TEXT";
    const OTHER_LOCAL: &str = "unclassified local";
    const NEW: &str = "new-group";
    let f = Fixture::new().await;
    let owner = owner_usage_cases::owner(&f).await;
    let customer = Reader::new(&f, f.space, 1).await;
    let metadata = f._cluster.temp.path().join("mixed-publishers.json");
    fs::write(
        &metadata,
        r#"{
        "openai/fixture-text":{"name":"Fixture"},
        "openai/text-sibling":{"name":"Sibling"},
        "anthropic/text-discovered":{"name":"Discovered"}
    }"#,
    )
    .unwrap();
    db::import_catalog_publishers(&f.admin, ORIGIN, &metadata)
        .await
        .unwrap();
    let sibling = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        sibling,
        SIBLING,
        30,
        ["2", ".4", "3"],
    )
    .await;
    let other = Uuid::new_v4();
    stock(&f.admin, f.scope, &f.a, other, OTHER, 30, ["2", ".4", "3"]).await;
    publish(&f.admin, other, 1, None).await;
    sqlx::query("UPDATE relay_hosted.model_display_layout SET model_order=$1")
        .bind([OTHER, SIBLING, MODEL].as_slice())
        .execute(&f.admin)
        .await
        .unwrap();
    let items = json!([
        {"model": SHARED_LOCAL, "publisher":"openai", "members":2, "enabled":false, "legacy_position":null},
        {"model": LOCAL, "publisher":"anthropic", "members":1, "enabled":true, "legacy_position":2},
        {"model": OTHER_LOCAL, "publisher":null, "members":1, "enabled":true, "legacy_position":1}
    ]);
    let accounts = json!({"revision":Uuid::new_v4(),"legacy_custom":true,"items":items});
    assert!(mixed_view(&owner, &customer.tag, &accounts).await.is_none());
    let read = |accounts| mixed_view(&owner, TAG, accounts);
    let initial = read(&accounts).await.unwrap();
    assert!(initial["has_custom_order"].as_bool().unwrap());
    assert_eq!(
        order(&initial["items"]),
        [OTHER, OTHER_LOCAL, SIBLING, MODEL, LOCAL]
    );
    let legacy = json!({"revision": Uuid::new_v4(), "legacy_custom": true, "items": [
        {"model":"newer", "publisher":"openai", "members":1, "enabled":false},
        {"model":SHARED_LOCAL, "publisher":"openai", "members":1, "enabled":true, "legacy_position":1},
        {"model":"older", "publisher":"openai", "members":1, "enabled":true, "legacy_position":3},
        {"model":"pinned", "publisher":"openai", "members":1, "enabled":true, "legacy_position":2}
    ]});
    assert_eq!(
        order(&read(&legacy).await.unwrap()["items"]),
        [OTHER, SIBLING, MODEL, "newer", "pinned", "older"]
    );
    assert_eq!(
        initial["items"][3]["local"],
        json!({
            "model": SHARED_LOCAL, "members": 2, "enabled":false, "only":false
        })
    );
    assert_eq!(initial["items"][4]["local"]["only"], true);
    let desired = [SIBLING, MODEL, LOCAL, OTHER_LOCAL, OTHER];
    let save =
        |revision, order, accounts| update_with_accounts(&owner, TAG, revision, order, accounts);
    for bad in [
        [SIBLING, LOCAL, MODEL, OTHER_LOCAL, OTHER].as_slice(),
        [SIBLING, MODEL, LOCAL, OTHER_LOCAL, OTHER_LOCAL].as_slice(),
        [SIBLING, MODEL, LOCAL, OTHER].as_slice(),
    ] {
        assert_eq!(
            update_with_accounts(&owner, TAG, &initial, bad, &accounts).await,
            Some(json!({"error":"invalid"}))
        );
    }
    let saved = save(&initial, &desired, &accounts).await.unwrap();
    assert_eq!(order(&saved["items"]), desired);
    assert_eq!(read(&accounts).await, Some(saved.clone()));
    let mut added = accounts.clone();
    added["items"].as_array_mut().unwrap().insert(
        0,
        json!({"model": NEW,"publisher":"google","members":1,"enabled":true}),
    );
    let new_group = mixed_view(&owner, TAG, &added).await.unwrap();
    assert_eq!(
        order(&new_group["items"]),
        [SIBLING, MODEL, LOCAL, OTHER_LOCAL, OTHER, NEW]
    );
    // The paid-only sibling retains its position. The exact paid row with
    // a differently spelled local binding is now a unified catalog anchor.
    added["items"].as_array_mut().unwrap().insert(
        1,
        json!({"model":"newer","publisher":"openai","members":1,"enabled":false}),
    );
    let projected = read(&added).await.unwrap();
    assert_eq!(
        order(&projected["items"]),
        [SIBLING, "newer", MODEL, LOCAL, OTHER_LOCAL, OTHER, NEW]
    );
    assert_eq!(projected["items"][2]["local"], initial["items"][3]["local"]);
    let stale = update_with_accounts(&owner, TAG, &saved, &[], &added).await;
    assert_eq!(stale, Some(json!({"error":"conflict"})));

    // The paid view inherits the group position even when none of that
    // publisher's saved model IDs belongs to the paid inventory.
    let late = Uuid::new_v4();
    stock(&f.admin, f.scope, &f.a, late, LATE, 30, ["2", ".4", "3"]).await;
    assert_eq!(
        order(&read(&accounts).await.unwrap()["items"]),
        [SIBLING, MODEL, LOCAL, LATE, OTHER_LOCAL, OTHER]
    );
    assert_eq!(order(&storefront(&customer).await.unwrap()), [MODEL, OTHER]);
    publish(&f.admin, late, 1, None).await;
    assert_eq!(
        order(&storefront(&customer).await.unwrap()),
        [MODEL, LATE, OTHER]
    );
    assert_eq!(
        order(&customer.read_status(24).await.unwrap()["items"]),
        [MODEL, LATE, OTHER]
    );
    let key_choices: Value =
        sqlx::query_scalar("SELECT relay_hosted.read_customer_key_models($1,$2,$3,$4)")
            .bind(ORIGIN)
            .bind(customer.provider)
            .bind(&[0x11_u8; 32][..])
            .bind(customer.tag.as_slice())
            .fetch_one(&customer.pool)
            .await
            .unwrap();
    assert_eq!(key_choices["items"], json!([MODEL, LATE, OTHER]));
    let latest = read(&accounts).await.unwrap();
    let reset = save(&latest, &[], &accounts).await.unwrap();
    assert_eq!(reset["has_custom_order"], false);
    assert_eq!(
        order(&reset["items"]),
        [MODEL, SIBLING, OTHER, OTHER_LOCAL, LATE, LOCAL]
    );
    assert_eq!(read(&accounts).await, Some(reset));
    assert_eq!(f.sends(), (0, 0));
}

async fn storefront(customer: &Reader) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.customer_text_models($1,$2,$3,$4)")
        .bind(ORIGIN)
        .bind(customer.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(customer.tag.as_slice())
        .fetch_one(&customer.pool)
        .await
        .unwrap()
}

fn order(view: &Value) -> Vec<&str> {
    view.as_array()
        .unwrap()
        .iter()
        .map(|row| row["model"].as_str().unwrap())
        .collect()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn catalog_order_keeps_complete_publisher_blocks_and_filters_only_after_ranking() {
    let f = Fixture::new().await;
    let owner = owner_usage_cases::owner(&f).await;
    let customer = Reader::new(&f, f.space, 1).await;
    let metadata = f._cluster.temp.path().join("catalog-publishers.json");
    fs::write(
        &metadata,
        r#"{"openai/fixture-text":{"name":"Fixture"},
             "openai/text-sibling":{"name":"Sibling"},
             "openai/text-discovered":{"name":"Discovered"}}"#,
    )
    .unwrap();
    assert!(
        db::import_catalog_publishers(&owner, ORIGIN, &metadata)
            .await
            .is_err()
    );
    let import = || db::import_catalog_publishers(&f.admin, ORIGIN, &metadata);
    assert_eq!(import().await.unwrap(), 6);
    let sibling = Uuid::new_v4();
    let other = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        sibling,
        SIBLING,
        30,
        ["2", ".4", "3"],
    )
    .await;
    stock(&f.admin, f.scope, &f.a, other, OTHER, 30, ["2", ".4", "3"]).await;
    publish(&f.admin, sibling, 1, Some("3.000000000001")).await;
    publish(&f.admin, other, 1, None).await;
    let key_models = || async {
        f.http
            .get(format!("{}/v1/models", f.server.url))
            .bearer_auth(&f.bearer)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let key_before = key_models().await;
    let key_items = key_before["data"].as_array().unwrap();
    assert_eq!(
        key_items
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [MODEL, SIBLING, OTHER]
    );
    let initial = view(&owner, TAG).await.unwrap();
    assert_eq!(order(&initial["items"]), [MODEL, SIBLING, OTHER]);
    assert_eq!(initial["items"][0]["publisher"], "openai");
    assert!(initial["items"][2]["publisher"].is_null());
    assert_eq!(
        order(&storefront(&customer).await.unwrap()),
        [MODEL, SIBLING, OTHER]
    );
    assert_eq!(import().await.unwrap(), 6);
    assert_eq!(view(&owner, TAG).await, Some(initial.clone()));
    assert!(view(&owner, &customer.tag).await.is_none());
    assert!(
        update(&owner, &customer.tag, &initial, &[OTHER, SIBLING, MODEL])
            .await
            .is_none()
    );
    for bad in [
        vec![MODEL, OTHER, SIBLING],
        vec![MODEL, MODEL, OTHER],
        vec![MODEL, SIBLING],
        vec!["FIXTURE-TEXT", SIBLING, OTHER],
    ] {
        assert_eq!(
            update(&owner, TAG, &initial, &bad).await,
            Some(json!({"error":"invalid"}))
        );
    }
    assert_eq!(
        update(&owner, TAG, &initial, &[MODEL, SIBLING, OTHER]).await,
        Some(initial.clone())
    );
    let a = update(&owner, TAG, &initial, &[OTHER, SIBLING, MODEL]);
    let b = update(&owner, TAG, &initial, &[SIBLING, MODEL, OTHER]);
    let (a, b) = tokio::join!(a, b);
    let conflict = Some(json!({"error":"conflict"}));
    assert_eq!(u8::from(a == conflict) + u8::from(b == conflict), 1);
    let latest = view(&owner, TAG).await.unwrap();
    let saved = update(&owner, TAG, &latest, &[OTHER, SIBLING, MODEL])
        .await
        .unwrap();
    assert_ne!(saved["revision"], initial["revision"]);
    let listing = storefront(&customer).await.unwrap();
    assert_eq!(order(&listing), [OTHER, SIBLING, MODEL]);
    assert_eq!(listing[1]["rates"]["input"], "3.000000000001");
    assert_eq!(listing[1]["revision"], "1");
    assert_eq!(
        listing[1]["formats"],
        json!({"input":["text"],"output":["text"]})
    );
    assert_eq!(listing[1]["relay_http_features"], json!([]));
    assert!(listing[1].get("source").is_none());
    assert_eq!(
        key_models().await,
        json!({"object":"list","data":[key_items[2],key_items[1],key_items[0]]})
    );
    for period in [24, 168] {
        assert_eq!(
            order(&customer.read_status(period).await.unwrap()["items"]),
            [OTHER, SIBLING, MODEL]
        );
    }

    sqlx::query("UPDATE relay_hosted.text_model_rules SET enabled=false WHERE id=$1")
        .bind(sibling)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(view(&owner, TAG).await, Some(saved.clone()));
    assert_eq!(order(&storefront(&customer).await.unwrap()), [OTHER, MODEL]);
    assert_eq!(
        order(&customer.read_status(24).await.unwrap()["items"]),
        [OTHER, MODEL]
    );
    let late = Uuid::new_v4();
    stock(&f.admin, f.scope, &f.b, late, LATE, 30, ["2", ".4", "3"]).await;
    let discovered = view(&owner, TAG).await.unwrap();
    assert_ne!(discovered["revision"], saved["revision"]);
    assert_eq!(order(&discovered["items"]), [OTHER, SIBLING, MODEL, LATE]);
    assert_eq!(
        update(&owner, TAG, &saved, &[MODEL, SIBLING, OTHER]).await,
        conflict
    );
    assert_eq!(order(&storefront(&customer).await.unwrap()), [OTHER, MODEL]);
    sqlx::query("UPDATE relay_hosted.text_model_rules SET enabled=true WHERE id=$1")
        .bind(sibling)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(storefront(&customer).await, Some(listing));
    assert_eq!(
        f.a.provider.sends.load(SeqCst) + f.b.provider.sends.load(SeqCst),
        0
    );
    assert!(
        sqlx::query("SELECT * FROM relay_hosted.reference_publishers")
            .fetch_all(&owner)
            .await
            .is_err()
    );
}
