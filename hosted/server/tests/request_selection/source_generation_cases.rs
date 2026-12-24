use super::{
    customer_reader::{Reader, setup_reader},
    refund_race::{OWNER, owner_session},
    *,
};

mod observations;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn named_key_roots_do_not_qualify_custom_nested_paths_or_sibling_protocols() {
    let f = Fixture::new().await;
    for (endpoint, expected) in [
        ("https://openrouter.ai/api/v1", Some("responses")),
        (
            "https://openrouter.ai/api/v1/chat/completions",
            Some("chat_completions"),
        ),
        ("https://openrouter.ai/api/v1/messages", Some("messages")),
        (
            "https://api.minimax.io/anthropic/v1/messages",
            Some("messages"),
        ),
        (
            "https://api.moonshot.ai/anthropic/v1/messages",
            Some("messages"),
        ),
        (
            "https://api.moonshot.cn/anthropic/v1/messages",
            Some("messages"),
        ),
        (
            "https://api.moonshot.cn/anthropic/v1/chat/completions",
            None,
        ),
        (
            "https://api.moonshot.ai.example.test/anthropic/v1/messages",
            None,
        ),
        ("https://api.minimax.io/anthropic/v1", None),
        ("https://openrouter.ai.example/api/v1", None),
        ("https://openrouter.ai/api/v1/interactions", None),
    ] {
        let wire =
            sqlx::query_scalar::<_, Option<String>>("SELECT relay_hosted.text_endpoint_wire($1)")
                .bind(endpoint)
                .fetch_one(&f.admin)
                .await
                .unwrap();
        assert_eq!(wire.as_deref(), expected);
    }
    let addresses = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.generation_addresses('https://openrouter.ai/api/v1') ORDER BY 1",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        addresses,
        [
            "https://openrouter.ai/api/v1",
            "https://openrouter.ai/api/v1/chat/completions",
            "https://openrouter.ai/api/v1/messages",
        ]
    );
    let hf = "https://router.huggingface.co/v1";
    let addresses: Vec<String> =
        sqlx::query_scalar("SELECT relay_hosted.generation_addresses($1) ORDER BY 1")
            .bind(hf)
            .fetch_all(&f.admin)
            .await
            .unwrap();
    assert_eq!(
        addresses,
        [
            hf.to_owned(),
            format!("{hf}/chat/completions"),
            format!("{hf}/messages")
        ]
    );
    for endpoint in [
        format!("{hf}/messages"),
        "https://openrouter.ai/api/v1/messages".into(),
        "https://api.anthropic.com/v1/messages".into(),
        "https://router.huggingface.co.example.test/v1/messages".into(),
    ] {
        let result: String = sqlx::query_scalar(
            "SELECT relay_hosted.approve_web_source('https://relay.example',$1,$2,'Fixture',$3,
                ARRAY['org/model:fast'],false,$1,$1)",
        )
        .bind([7u8; 32].as_slice())
        .bind(Uuid::new_v4())
        .bind(&endpoint)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(
            result,
            if zenith_relay_core::providers::keys::router_messages(&endpoint) {
                "denied" // valid syntax does not bypass the session requirement
            } else {
                "invalid"
            }
        );
    }
    for host in ["api.moonshot.cn", "api.moonshot.ai", "api.minimax.io"] {
        let base = format!("https://{host}/v1");
        let addresses: Vec<String> =
            sqlx::query_scalar("SELECT relay_hosted.generation_addresses($1) ORDER BY 1")
                .bind(&base)
                .fetch_all(&f.admin)
                .await
                .unwrap();
        assert_eq!(
            addresses,
            [
                format!("https://{host}/anthropic/v1/messages"),
                base.clone(),
                format!("{base}/chat/completions"),
            ]
        );
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_large_router_catalog_is_an_observation_not_a_publication() {
    let origin = "https://localhost:1440";
    let f = Fixture::setup_at(origin, false).await;
    owner_session(&f.admin).await;
    let models: Vec<_> = (0..4096).map(|n| format!("fixture/model-{n:04}")).collect();
    for (source, endpoint, accepted) in [
        (f.a.id, "https://router.huggingface.co/v1/messages", true),
        (
            f.b.id,
            "https://router.huggingface.co.example.test/v1",
            false,
        ),
    ] {
        // Database-only fixtures. No key, discovery HTTP or model check.
        sqlx::query(
            "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,
                actor,label,endpoint,models,proxied,expires_at,committed_at)
             SELECT id,gen_random_uuid(),$1,owner_user_id,'Catalog fixture',$2,
                ARRAY[]::text[],false,now()+interval '2 minutes',now()
             FROM relay_hosted.installations",
        )
        .bind(source)
        .bind(endpoint)
        .execute(&f.admin)
        .await
        .unwrap();
        let job: Value = sqlx::query_scalar("SELECT relay_hosted.take_web_catalog_refresh($1,$2)")
            .bind(origin)
            .bind([source].as_slice())
            .fetch_one(&f.admin)
            .await
            .unwrap();
        assert_eq!(job["endpoint"], endpoint);
        let lease = Uuid::parse_str(job["lease"].as_str().unwrap()).unwrap();
        let finish = || {
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.finish_web_catalog_refresh($1,$2,$3)",
            )
            .bind(origin)
            .bind(lease)
            .bind(&models)
            .fetch_one(&f.admin)
        };
        assert_eq!(finish().await.unwrap(), accepted);
        assert!(
            !finish().await.unwrap(),
            "a completed lease cannot be reused"
        );
        let stored: Option<Vec<String>> = sqlx::query_scalar(
            "SELECT models FROM relay_hosted.web_source_catalogs WHERE source_id=$1",
        )
        .bind(source)
        .fetch_optional(&f.admin)
        .await
        .unwrap();
        assert_eq!(stored.as_ref(), accepted.then_some(&models));
    }
    let public: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM relay_hosted.text_inventory WHERE model=ANY($1))",
    )
    .bind(&models)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(!public);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn generation_rules_filter_same_wire_supply_until_reset() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 61).await;
    let endpoint = format!("{}/v1", f.a.listener.url);
    let messages = format!("{endpoint}/messages");
    let chat = format!("{endpoint}/chat/completions");
    let interactions = format!("{endpoint}/interactions");
    sqlx::query(
        "WITH source AS (
            INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,actor,
                label,endpoint,models,proxied,expires_at,committed_at)
            SELECT id,gen_random_uuid(),$1,owner_user_id,'Fixture',$2,
                ARRAY[]::text[],false,now()+interval '2 minutes',now() FROM relay_hosted.installations
            RETURNING installation_id
         ) INSERT INTO relay_hosted.reference_publishers
            SELECT installation_id,$3,'openai' FROM source",
    )
    .bind(f.a.id)
    .bind(&endpoint)
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    for (url, proxied, expected) in [
        (endpoint.as_str(), false, true),
        (&messages, false, true),
        (&chat, false, true),
        (&interactions, false, true),
        (&messages, true, false),
        ("https://different.example/v1/messages", false, false),
        ("https://different.example/v1beta", false, false),
        ("https://different.example/v1/interactions", false, false),
    ] {
        let allowed = sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.source_copy_route(id,$1,$2,$3) FROM relay_hosted.installations",
        )
        .bind(f.a.id)
        .bind(url)
        .bind(proxied)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(allowed, expected);
    }
    let view = |tag: &[u8]| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_source_generation($1,$2,$3)",
        )
        .bind(ORIGIN)
        .bind(tag.to_vec())
        .bind(f.a.id)
        .fetch_one(&reader.pool)
    };
    let save = |tag: &[u8], revision: i64, choices: Value| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.save_source_generation($1,$2,$3,$4,$5)",
        )
        .bind(ORIGIN)
        .bind(tag.to_vec())
        .bind(f.a.id)
        .bind(revision)
        .bind(choices)
        .fetch_one(&reader.pool)
    };
    let manual = json!({"openai":"messages"});
    assert!(view(&reader.tag).await.unwrap().is_none());
    assert_eq!(
        save(&reader.tag, 0, manual.clone()).await.unwrap(),
        "denied"
    );
    let initial = view(OWNER).await.unwrap().unwrap();
    assert_eq!(initial["group_overrides"], json!({}));
    assert_eq!(
        initial["items"],
        json!([{"model":MODEL,"group":"openai","wires":["chat_completions","gemini","gemini_interactions","messages","responses"],"verified_wires":["responses"]}])
    );
    assert_eq!(
        save(OWNER, 0, json!({"openai":"gemini"})).await.unwrap(),
        "saved"
    );
    assert_eq!(
        view(OWNER).await.unwrap().unwrap()["items"][0]["verified_wires"],
        json!(["responses"])
    );
    let rules: Value = sqlx::query_scalar("SELECT relay_hosted.owner_text_rules($1,$2)")
        .bind(ORIGIN)
        .bind(OWNER)
        .fetch_one(&reader.pool)
        .await
        .unwrap();
    let pending = rules
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["id"] == json!(f.a.item))
        .unwrap();
    assert_eq!(pending["ready"], false);
    assert_eq!(save(OWNER, 1, json!({})).await.unwrap(), "saved");
    assert_eq!(
        save(OWNER, 2, json!({"openai":"not-a-wire"}))
            .await
            .unwrap(),
        "invalid"
    );
    for (revision, wire) in [(2, "chat_completions"), (3, "gemini_interactions")] {
        assert_eq!(
            save(OWNER, revision, json!({"openai":wire})).await.unwrap(),
            "saved"
        );
        let view = view(OWNER).await.unwrap().unwrap();
        assert_eq!(view["group_overrides"]["openai"], wire);
        assert_eq!(view["items"][0]["verified_wires"], json!(["responses"]));
    }
    assert_eq!(save(OWNER, 4, json!({})).await.unwrap(), "saved");

    let alternate = Uuid::new_v4();
    // Synthetic qualification on the sibling endpoint. The Responses offer is unchanged.
    text_fixture_store::stock_native(
        &f.admin,
        f.scope,
        (f.a.id, &messages, "messages"),
        alternate,
        MODEL,
        (1000, 1000),
        ["2", ".50", "3"],
    )
    .await;
    let available = view(OWNER).await.unwrap().unwrap();
    assert_eq!(
        available["items"][0]["verified_wires"],
        json!(["messages", "responses"])
    );
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(
        held.quotes(&f.worker)
            .await
            .iter()
            .any(|row| row.0 == f.a.item)
    );
    assert_eq!(save(OWNER, 5, manual.clone()).await.unwrap(), "saved");
    assert_eq!(save(OWNER, 5, manual.clone()).await.unwrap(), "saved");
    let saved = view(OWNER).await.unwrap().unwrap();
    assert_eq!(saved["revision"], "6");
    assert_eq!(saved["group_overrides"], manual);
    assert_eq!(save(OWNER, 5, json!({})).await.unwrap(), "conflict");
    // Re-check a hold acquired before the change; neither the old Responses
    // binding nor the Messages binding can dispatch it on this source.
    assert!(!held.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(!held.claim(&f, f.a.id, alternate, 1).await);
    assert!(held.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    let native_supply = sqlx::query_scalar::<_, Uuid>(
        "SELECT s.id FROM relay_hosted.text_inventory i CROSS JOIN LATERAL relay_hosted.text_basis_supply(i,true) s
         WHERE i.id=$1",
    )
    .bind(alternate)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(native_supply, [alternate]);

    assert_eq!(save(OWNER, 6, json!({})).await.unwrap(), "saved");
    let auto = view(OWNER).await.unwrap().unwrap();
    assert_eq!(auto["revision"], "7");
    assert_eq!(auto["group_overrides"], json!({}));
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(held.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(f.sends(), (0, 0));
}
