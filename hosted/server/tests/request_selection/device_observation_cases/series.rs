use super::*;
use zenith_relay_hosted::{auth::Admin, http};
use zenith_relay_hosted_device::{DeviceKey, DeviceOverview};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn desktop_series_uses_rolling_windows_and_redacted_measurements() {
    let f = Fixture::new().await;
    let runtime = owner_usage_cases::owner(&f).await;
    let config = fixture_config();
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    let server = Listener::start(
        http::router(
            http::StateData {
                pool: runtime,
                origin: ORIGIN.into(),
                display_name: config.branding.name.clone(),
                logo: None,
                landing_activity: false,
                policies: config.policies.clone(),
                public_pricing: Default::default(),
                capture: None,
                auth: Admin::configured(&config).unwrap(),
                customer: None,
            },
            None,
        )
        .unwrap(),
    )
    .await;
    let overview = Device::save(&f, &["overview.read"]).await;
    let usage = Device::save(&f, &["usage.read"]).await;
    let bearer = async |d: &Device| {
        let value = format!("rhd1.{}.{}.{}", d.installation, d.id, "3a".repeat(32));
        let (_, _, proof) = DeviceKey::presented(ORIGIN, &value).unwrap();
        sqlx::query("UPDATE relay_hosted.management_devices SET verifier=$2 WHERE id=$1")
            .bind(d.id)
            .bind(proof.as_slice())
            .execute(&f.admin)
            .await
            .unwrap();
        value
    };
    let tag = bearer(&overview).await;
    let get = |view, hours| {
        f.http.get(format!(
            "{}/api/hosted/v1/device/overview/{view}?hours={hours}",
            server.url
        ))
    };
    assert_eq!(get("series", 24).send().await.unwrap().status(), 401);
    assert_eq!(
        get("series", 24)
            .bearer_auth(bearer(&usage).await)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        get("series", 25)
            .bearer_auth(&tag)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let read = async |view, hours| {
        let reply = get(view, hours).bearer_auth(&tag).send().await.unwrap();
        assert_eq!(reply.status(), 200);
        assert_eq!(reply.headers()["cache-control"], "no-store");
        let envelope: Value = reply.json().await.unwrap();
        envelope["data"].clone()
    };
    let empty = read("series", 24).await;
    let result = &empty["result"];
    assert_eq!(result["total_tokens"], "0");
    assert_eq!(result["metrics"]["generation"], Value::Null);
    let blank = json!({"requests":"0","input_tokens":null,"output_tokens":null,"generation":null});
    assert_eq!(result["buckets"], json!(vec![blank.clone(); 24]));

    let seed = async |offset: &str,
                      execution: &str,
                      input: Option<i64>,
                      output: Option<i64>|
           -> Uuid {
        sqlx::query_scalar("INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
            input_bound,output_bound,held,started_at,claim_by,close_by,execution,input_tokens,output_tokens)
            SELECT k.workspace_id,k.id,$2,1,k.verifier,k.verifier,1,1,0,stamp,stamp+interval '1 hour',
                stamp+interval '2 hours',$4,$5,$6 FROM relay_hosted.customer_keys k
            CROSS JOIN (SELECT statement_timestamp()+$3::text::interval AS stamp) s WHERE k.id=$1 RETURNING id")
            .bind(f.key).bind(f.offer).bind(offset).bind(execution).bind(input).bind(output)
            .fetch_one(&f.admin).await.unwrap()
    };
    let missing = seed("-1420 minutes", "failed", None, None).await;
    seed("-1360 minutes", "failed", Some(10), None).await;
    let late = seed("-1355 minutes", "failed", Some(8), Some(4)).await;
    seed("-90 minutes", "completed", Some(0), Some(0)).await;
    seed("-25 hours", "completed", Some(2), Some(5)).await;
    seed("-200 hours", "completed", Some(6), Some(4)).await;
    seed("-721 hours", "failed", Some(3), Some(7)).await;
    seed("5 minutes", "failed", Some(30), Some(70)).await;
    sqlx::query("INSERT INTO relay_hosted.text_late_usage(request_id,input_tokens,output_tokens,valued_micro_usd) VALUES ($1,14,9,0)")
        .bind(late).execute(&f.admin).await.unwrap();

    let snapshot = read("series", 24).await;
    let mut result = snapshot["result"].clone();
    assert_eq!(result["requests"], "4");
    assert_eq!(result["errors"], "3");
    assert_eq!(result["token_samples"], "2");
    assert_eq!(result["partial_tokens"], "2");
    assert_eq!(result["total_tokens"], "23");
    let buckets = result.as_object_mut().unwrap().remove("buckets").unwrap();
    assert_eq!(
        buckets[0],
        json!({"requests":"1","input_tokens":null,"output_tokens":null,"generation":null})
    );
    assert_eq!(
        buckets[1],
        json!({"requests":"2","input_tokens":"14","output_tokens":"9","generation":null})
    );
    assert_eq!(buckets[2], blank);
    assert_eq!(
        buckets[22],
        json!({"requests":"1","input_tokens":"0","output_tokens":"0","generation":null})
    );
    assert_eq!(buckets[23], blank);
    let mut older = read("metrics", 24).await["result"].clone();
    older["as_of_ms"] = result["as_of_ms"].clone();
    assert_eq!(result, older);
    let wire = snapshot.to_string();
    for id in [f.space, f.key, f.offer, f.a.id, f.b.id, missing, late] {
        assert!(!wire.contains(&id.to_string()));
    }
    for (hours, len, count, tokens) in [(168, 7, "5", "30"), (720, 30, "6", "40")] {
        let dto: DeviceOverview = serde_json::from_value(read("series", hours).await).unwrap();
        assert_eq!(dto.result.hours, hours);
        assert_eq!(dto.result.requests, count);
        assert_eq!(dto.result.total_tokens.as_deref(), Some(tokens));
        assert_eq!(dto.result.buckets.unwrap().len(), len);
    }
    sqlx::query(
        "UPDATE relay_hosted.management_devices SET revoked_at=now(),revision=3 WHERE id=$1",
    )
    .bind(overview.id)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        get("series", 24)
            .bearer_auth(&tag)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(f.sends(), (0, 0));
}
