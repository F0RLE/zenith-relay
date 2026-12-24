use super::*;
use serde_json::json;

const PATH: &str = "operations/workers";

async fn list(f: &OwnerFixture) -> Value {
    let result = f
        .client
        .get(format!("{}/api/hosted/v1/admin/{PATH}", f.origin))
        .header(header::COOKIE, &f.cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    result["data"].clone()
}

async fn apply(f: &OwnerFixture, input: &Value, status: StatusCode) -> Value {
    let options = f
        .send(&format!("{PATH}/options"), input, StatusCode::OK)
        .await;
    assert_eq!(options["data"]["method"], "recent_verification");
    let id = options["data"]["confirmation_id"].as_str().unwrap();
    let verify = format!("{PATH}/{id}/verify");
    let result = f.send(&verify, &json!({}), status).await;
    if status == StatusCode::OK {
        assert_eq!(result["data"]["operation_id"], input["operation_id"]);
    }
    f.send(&verify, &json!({}), StatusCode::CONFLICT).await;
    result
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn worker_card_is_owner_only_and_pausing_preserves_the_enrollment() {
    // The loopback control listener is behind the simulated HTTPS origin.
    let f = owner_at_origin(Default::default(), None, Some("https://localhost")).await;
    let id = Uuid::new_v4();
    let change = |action: &str, revision: &str| json!({"operation_id":Uuid::new_v4(), "action":action, "id":id, "revision":revision});
    let mut input = change("add", "0");
    input["label"] = json!("Fixture node");
    let options = format!("{PATH}/options");
    let post = || f.post(&options, &input);
    assert_eq!(
        post().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post()
            .header(header::COOKIE, &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = apply(&f, &input, StatusCode::OK).await;
    let command = response["data"]["command"].as_str().unwrap();
    assert!(command.contains("https://localhost") && command.contains(&id.to_string()));
    let data = list(&f).await;
    assert_eq!(data["secure"], true);
    assert_eq!(data["primary"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(data["primary"]["host"]["cores"].is_number());
    assert!(data["primary"].get("id").is_none());
    let row = &data["workers"][0];
    assert_eq!(row["pending"], true);
    assert_eq!(row["automatic"], true);
    assert_eq!(row["slots"], 32);
    assert!(row.get("ticket").is_none() && row.get("command").is_none());
    sqlx::query(
        "UPDATE relay_hosted.worker_links SET ticket=NULL,certificate=sha256(uuid_send(id))
         WHERE id=$1",
    )
    .bind(id)
    .execute(&f.boot)
    .await
    .unwrap();
    apply(&f, &change("pause", "1"), StatusCode::OK).await;
    let paused = &list(&f).await["workers"][0];
    assert_eq!(paused["enabled"], false);
    assert_eq!(paused["revision"], "2");
    let stale = apply(&f, &change("resume", "1"), StatusCode::CONFLICT).await;
    assert_eq!(stale["error"]["code"], "worker_changed");
    apply(&f, &change("resume", "2"), StatusCode::OK).await;
    let mut resize = change("resize", "3");
    resize["slots"] = json!(7);
    apply(&f, &resize, StatusCode::OK).await;
    let resumed = &list(&f).await["workers"][0];
    assert_eq!(resumed["enabled"], true);
    assert_eq!(resumed["slots"], 7);
    assert_eq!(resumed["automatic"], false);
    assert_eq!(resumed["pending"], false);
    let mut rename = change("rename", "4");
    rename["label"] = json!(" ");
    f.send(&options, &rename, StatusCode::BAD_REQUEST).await;
    rename["label"] = json!("Helsinki");
    apply(&f, &rename, StatusCode::OK).await;
    let renamed = &list(&f).await["workers"][0];
    assert_eq!(renamed["label"], "Helsinki");
    assert_eq!(renamed["slots"], 7);
    assert_eq!(renamed["automatic"], false);
    let mut auto = change("auto", "5");
    auto["slots"] = json!(5);
    f.send(&options, &auto, StatusCode::BAD_REQUEST).await;
    apply(&f, &change("auto", "5"), StatusCode::OK).await;
    let restored = &list(&f).await["workers"][0];
    assert_eq!(restored["automatic"], true);
    assert_eq!(restored["slots"], 32);
    assert_eq!(restored["label"], "Helsinki");
    apply(&f, &change("remove", "6"), StatusCode::OK).await;
    assert_eq!(list(&f).await["workers"], json!([]));
}
