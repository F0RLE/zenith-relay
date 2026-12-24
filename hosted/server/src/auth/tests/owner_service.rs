use super::*;
use serde_json::json;

const CHANGE: &str = "operations/service/transitions";
const OPTIONS: &str = "operations/service/transitions/options";

fn command(revision: &str, target: &str, reason: &str) -> Value {
    json!({
        "operation_id": Uuid::new_v4(), "expected_revision": revision,
        "target": target, "reason_code": reason, "candidate_ids": []
    })
}

async fn prepare(f: &OwnerFixture, change: &Value) -> String {
    let reply = f.send(OPTIONS, change, StatusCode::OK).await;
    assert_eq!(reply["data"]["method"], "recent_verification");
    let id = reply["data"]["confirmation_id"].as_str().unwrap();
    format!("{CHANGE}/{id}/verify")
}

async fn readiness(f: &OwnerFixture) -> Value {
    let reply: Value = f
        .client
        .get(format!(
            "{}/api/hosted/v1/admin/operations/readiness",
            f.origin
        ))
        .header(header::COOKIE, &f.cookie)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    reply["data"].clone()
}

async fn reject_unqualified_launch(f: &OwnerFixture) {
    let live = command("2", "live", "resume_runtime");
    for path in [CHANGE, OPTIONS] {
        let invalid = f.send(path, &live, StatusCode::BAD_REQUEST).await;
        assert_eq!(invalid["error"]["code"], "invalid_scope");
    }
    let update = "UPDATE relay_hosted.service_control SET mode='live'";
    let denied = sqlx::query(update)
        .execute(&f.state.pool)
        .await
        .unwrap_err();
    assert_eq!(
        denied.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
    let rejected = sqlx::query(update).execute(&f.boot).await.unwrap_err();
    assert_eq!(
        rejected.as_database_error().unwrap().constraint(),
        Some("private_admission_mode")
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn runtime_confirmation_is_revision_bound_and_never_grants_live_access() {
    let f = owner_fixture(Default::default()).await;
    let setup = readiness(&f).await;
    assert_eq!(setup["mode"], "setup");
    assert_eq!(setup["checks"].as_array().unwrap().len(), 9);
    db::enable_runtime_workspace(&f.boot, &f.state.origin)
        .await
        .unwrap();
    let state = || {
        sqlx::query_as::<_, (String, i64, Option<Uuid>, i64)>(
            "SELECT mode,revision,qualification_scope_ref,
             (SELECT count(*) FROM relay_hosted.configuration_revisions)
             FROM relay_hosted.service_control",
        )
        .fetch_one(&f.boot)
    };
    let scope = state().await.unwrap().2.unwrap();
    reject_unqualified_launch(&f).await;
    assert_eq!(
        state().await.unwrap(),
        ("qualification".into(), 2, Some(scope), 1)
    );

    let pause = || command("2", "maintenance", "pause_runtime");
    let operations = [pause(), pause()];
    let unconfirmed = f.send(CHANGE, &operations[0], StatusCode::FORBIDDEN).await;
    assert_eq!(unconfirmed["error"]["code"], "owner_confirmation_required");
    let paths = [
        prepare(&f, &operations[0]).await,
        prepare(&f, &operations[1]).await,
    ];
    let verify = |index: usize| {
        f.post(&paths[index], &json!({}))
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .send()
    };
    let (first, second) = tokio::join!(verify(0), verify(1));
    let mut replies = [first.unwrap(), second.unwrap()];
    let winner = usize::from(replies[0].status() != StatusCode::OK);
    replies.swap(0, winner);
    let [applied, conflict] = replies;
    assert_eq!(applied.status(), StatusCode::OK);
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["code"],
        "revision_conflict"
    );
    drop(applied); // Lost receipt: recover the original operation, not a fresh transition.
    let receipt = f.send(CHANGE, &operations[winner], StatusCode::OK).await;
    assert_eq!(
        receipt["data"],
        json!({"applied":true,"operation_id":operations[winner]["operation_id"]})
    );
    f.send(&paths[winner], &json!({}), StatusCode::CONFLICT)
        .await;
    assert_eq!(state().await.unwrap(), ("maintenance".into(), 3, None, 2));

    for enabled in [false, true] {
        let reply = f
            .client
            .patch(format!("{}/api/hosted/v1/admin/api-access", f.origin))
            .header(header::ORIGIN, &f.state.origin)
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .json(&json!({"enabled": enabled}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(
            reply.json::<Value>().await.unwrap()["data"]["enabled"],
            enabled
        );
        assert_eq!(state().await.unwrap(), ("maintenance".into(), 3, None, 2));
    }
    let paused = readiness(&f).await;
    assert_eq!(paused["mode"], "maintenance");
    assert_eq!(paused["runtime_workspace"], true);
    assert_eq!(paused["checks"], json!([]));
    let resume = command("3", "qualification", "resume_runtime");
    let mut reused = resume.clone();
    reused["operation_id"] = operations[winner]["operation_id"].clone();
    f.send(OPTIONS, &reused, StatusCode::CONFLICT).await;
    let path = prepare(&f, &resume).await;
    f.send(&path, &json!({}), StatusCode::OK).await;
    let old = f.send(OPTIONS, &operations[winner], StatusCode::OK).await;
    assert_eq!(old["data"], receipt["data"]);
    assert_eq!(
        state().await.unwrap(),
        ("qualification".into(), 4, Some(scope), 3)
    );
}
