use super::*;

async fn expect_error(request: reqwest::RequestBuilder, status: StatusCode, code: &str) {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), status, "{}", response.url().path());
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        code
    );
}

async fn data(request: reqwest::RequestBuilder) -> Value {
    let response = request.send().await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.url().path()
    );
    response.json::<Value>().await.unwrap()["data"].take()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn customer_history_preserves_periods_session_and_installation_checks() {
    with_control_site(async |site, boot, _, owner, realm| {
        let review = site.sign_in("google", "first").await;
        let candidate = location(&review)
            .strip_prefix("/login#review=")
            .unwrap()
            .parse()
            .unwrap();
        approve_testers(boot, owner, realm, &[candidate]).await;

        let session = cookie(&site.sign_in("google", "first").await, SESSION);
        let account = site.account(&session).await;
        let start = |body: Value| {
            site.post("usage/reports")
                .header(header::COOKIE, &session)
                .header("x-relay-csrf", account["csrf_token"].as_str().unwrap())
                .json(&body)
        };
        let report = data(start(json!({"hours":720}))).await;
        let report_id = report["report_id"].as_str().unwrap();
        let summary = format!("usage/reports/{report_id}");
        let requests = format!("usage/requests?report={report_id}");
        let export = format!("{summary}/csv");
        let get = |path: &str, session: &str| site.get(path).header(header::COOKIE, session);
        let reads = [
            ("models", "items"),
            ("wallet/entries", "items"),
            ("wallet/entries?hours=720", "items"),
            ("models/status", "items"),
            ("account/sessions", "sessions"),
            ("keys", "keys"),
            ("notifications", "items"),
            ("payments", "items"),
            ("payments/methods", "items"),
            (&summary, "buckets"),
            (&requests, "items"),
        ];
        let unknown_session = format!("{SESSION}={}", "00".repeat(32));
        for (path, key) in reads {
            assert!(data(get(path, &session)).await[key].is_array(), "{path}");
            expect_error(
                get(path, &unknown_session),
                StatusCode::UNAUTHORIZED,
                "customer_unauthorized",
            )
            .await;
        }
        for (path, hours) in [
            ("models/status", 24),
            ("models/status?hours=168", 168),
            (&summary, 720),
        ] {
            assert_eq!(data(get(path, &session)).await["hours"], hours);
        }
        let download = get(&export, &session).send().await.unwrap();
        assert_eq!(download.status(), StatusCode::OK);
        assert_eq!(download.headers()[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        assert!(download.text().await.unwrap().starts_with("request_id,"));
        for (path, code) in [
            (format!("usage/reports/{}", Uuid::new_v4()), "report_not_found"),
            (format!("payments/{}", Uuid::new_v4()), "not_found"),
        ] {
            expect_error(get(&path, &session), StatusCode::NOT_FOUND, code).await;
        }
        let referrals = "account/referrals";
        assert!(data(get(referrals, &session)).await.is_object());
        expect_error(
            get(referrals, &unknown_session),
            StatusCode::UNAUTHORIZED,
            "customer_unauthorized",
        )
        .await;

        let invalid_reads = [
            "wallet/entries?hours=0",
            "models/status?hours=720",
            "usage/requests?unexpected=value",
        ];
        expect_error(
            site.get(invalid_reads[0]),
            StatusCode::UNAUTHORIZED,
            "customer_unauthorized",
        )
        .await;
        expect_error(
            site.get(invalid_reads[2]),
            StatusCode::BAD_REQUEST,
            "invalid_filter",
        )
        .await;
        for body in [json!({}), json!({"hours":0})] {
            expect_error(start(body), StatusCode::BAD_REQUEST, "invalid_filter").await;
        }

        let last_seen = || {
            sqlx::query_scalar::<_, String>(
                "SELECT last_seen_at::text FROM relay_hosted.customer_sessions",
            )
            .fetch_one(boot)
        };
        let seen = last_seen().await.unwrap();
        for edit in [
            "UPDATE relay_hosted._sqlx_migrations SET checksum=checksum || '\\x00'::bytea WHERE version=1;",
            "UPDATE relay_hosted._sqlx_migrations SET checksum=substring(checksum for octet_length(checksum)-1) WHERE version=1;
             UPDATE relay_hosted.service_control SET mode='maintenance',qualification_scope_ref=NULL,restore_operation=gen_random_uuid();",
        ] {
            sqlx::raw_sql(edit).execute(boot).await.unwrap();
            for path in reads.map(|(path, _)| path).into_iter().chain([export.as_str()]) {
                expect_error(
                    get(path, &session),
                    StatusCode::SERVICE_UNAVAILABLE,
                    "customer_unavailable",
                )
                .await;
            }
            for path in invalid_reads {
                expect_error(get(path, &session), StatusCode::BAD_REQUEST, "invalid_filter").await;
            }
            assert_eq!(last_seen().await.unwrap(), seen);
        }
    })
    .await;
}
