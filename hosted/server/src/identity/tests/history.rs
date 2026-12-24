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
async fn key_model_access_http_requires_csrf_and_preserves_the_policy_on_reissue() {
    with_control_site(async |site, boot, _, owner, realm| {
        let mut candidates = Vec::new();
        for subject in ["first", "second"] {
            let review = site.sign_in("google", subject).await;
            candidates.push(location(&review).strip_prefix("/login#review=").unwrap().parse().unwrap());
        }
        let scope = approve_testers(boot, owner, realm, &candidates).await;
        let session = cookie(&site.sign_in("google", "first").await, SESSION);
        let other = cookie(&site.sign_in("google", "second").await, SESSION);
        let account = site.account(&session).await;
        let their_account = site.account(&other).await;
        let csrf = account["csrf_token"].as_str().unwrap();

        sqlx::query(
            "WITH stock AS (
                INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,
                    uses_proxy,base_url,model,source_label,max_input_bytes,max_output_tokens,
                    tokens_per_byte,overhead_tokens,close_after_s,valid_until)
                SELECT gen_random_uuid(),$1,gen_random_uuid(),1,0,false,'https://provider.example/v1',
                    m,'Fixture',1000,100,1,0,65,now()+interval '20 minutes'
                FROM unnest(ARRAY['fixture-a','fixture-b','fixture-unpublished']) m RETURNING *
            ), offers AS (
                INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,
                    base_url,model,revision,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,
                    input_rate,cached_rate,output_rate,close_after_s)
                SELECT gen_random_uuid(),id,scope_id,source_id,1,base_url,model,1,1000,100,1,0,3,1,5,65
                FROM stock WHERE model<>'fixture-unpublished' RETURNING *
            ), prices AS (
                INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
                SELECT inventory_id,1,1,0.25,1 FROM offers RETURNING item,revision
            )
            INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,enabled,last_offer,
                first_live_revision,purchase_revision)
            SELECT s.id,s.scope_id,s.model,true,o.id IS NOT NULL,o.id,o.revision,p.revision
            FROM stock s LEFT JOIN offers o ON o.inventory_id=s.id LEFT JOIN prices p ON p.item=s.id",
        ).bind(scope).execute(boot).await.unwrap();

        let get = |path: &str| site.get(path).header(header::COOKIE, &session);
        let setup = data(get("account/setup")).await;
        assert_eq!(setup, json!({"workspace_id":account["workspace_id"],"step":"key","funding":"none"}));
        expect_error(site.get("account/setup"), StatusCode::UNAUTHORIZED, "customer_unauthorized").await;
        assert_eq!(data(get("keys/models")).await["items"], json!(["fixture-a", "fixture-b"]));
        let command = json!({"operation_id":Uuid::new_v4(),"name":"Fixture","allowed_models":["fixture-b"],
            "monthly_limit_micro_usd":"20000000"});
        let create = |body: &Value| site.post("keys").header(header::COOKIE, &session)
            .header("x-relay-csrf", csrf).json(body);
        let issued = data(create(&command)).await;
        assert!(issued["secret"].is_string());
        assert_eq!(data(get("account/setup")).await["step"], "connect");
        assert_eq!(data(site.get("account/setup").header(header::COOKIE, &other)).await["step"], "key");
        assert_eq!(issued["key"]["allowed_models"], json!(["fixture-b"]));
        assert_eq!(issued["key"]["model_policy_revision"], "0");
        assert_eq!(issued["key"]["monthly_limit_micro_usd"], "20000000");
        assert_eq!(issued["key"]["month_charged_micro_usd"], "0");
        assert_eq!(issued["key"]["month_reserved_micro_usd"], "0");
        let id = issued["key"]["id"].as_str().unwrap();
        let edit = |cookie: &str, body: Value| site.client.put(format!("{}{API}/keys/{id}/models", site.url))
            .header(header::ORIGIN, &site.url).header(header::COOKIE, cookie).json(&body);
        let updated = json!({"expected_revision":"0","allowed_models":["fixture-a"]});
        expect_error(edit(&session, updated.clone()), StatusCode::FORBIDDEN, "customer_forbidden").await;
        expect_error(
            edit(&other, updated.clone()).header("x-relay-csrf", their_account["csrf_token"].as_str().unwrap()),
            StatusCode::NOT_FOUND, "not_found",
        ).await;
        let change = |body: Value| edit(&session, body).header("x-relay-csrf", csrf);
        expect_error(change(json!({"expected_revision":"0"})), StatusCode::BAD_REQUEST, "invalid_key_request").await;
        expect_error(
            change(json!({"expected_revision":"0","allowed_models":["fixture-unpublished"]})),
            StatusCode::BAD_REQUEST, "invalid_key_models",
        ).await;
        let result = data(change(updated.clone())).await;
        assert_eq!(result["key"]["allowed_models"], json!(["fixture-a"]));
        assert_eq!(result["key"]["model_policy_revision"], "1");
        assert!(result.get("secret").is_none());
        assert_eq!(data(change(updated)).await, result);
        expect_error(
            change(json!({"expected_revision":"0","allowed_models":null})), StatusCode::CONFLICT, "key_conflict",
        ).await;

        let repeated = data(create(&command)).await;
        assert!(repeated.get("secret").is_none());
        assert_eq!(repeated["key"], result["key"]);
        let mut conflict = command.clone();
        conflict["monthly_limit_micro_usd"] = Value::Null;
        expect_error(create(&conflict), StatusCode::CONFLICT, "key_conflict").await;
        let budget = |body: Value| site.client.put(format!("{}{API}/keys/{id}/budget", site.url))
            .header(header::ORIGIN, &site.url).header(header::COOKIE, &session).json(&body);
        let limit = json!({"expected_revision":"0","monthly_limit_micro_usd":"1234567"});
        expect_error(budget(limit.clone()), StatusCode::FORBIDDEN, "customer_forbidden").await;
        let adjust = |body: Value| budget(body).header("x-relay-csrf", csrf);
        for bad in [json!({"expected_revision":"0"}), json!({"expected_revision":"0","monthly_limit_micro_usd":"0"}),
            json!({"expected_revision":"0","monthly_limit_micro_usd":"9223372036854775808"})] {
            expect_error(adjust(bad), StatusCode::BAD_REQUEST, "invalid_key_request").await;
        }
        let edited = data(adjust(limit.clone())).await;
        assert_eq!(edited["key"]["budget_revision"], "1");
        assert_eq!(data(adjust(limit)).await, edited);
        assert_eq!(data(create(&command)).await, edited);
        expect_error(adjust(json!({"expected_revision":"0","monthly_limit_micro_usd":null})),
            StatusCode::CONFLICT, "key_conflict").await;
        let mut rotate = json!({
            "operation_id":Uuid::new_v4(),"name":"Fixture","replaces_key_id":id,
        });
        // A client that still promises a second key cannot invalidate the first.
        expect_error(create(&rotate), StatusCode::CONFLICT, "key_conflict").await;
        rotate["expected_operation_id"] = command["operation_id"].clone();
        expect_error(site.post("keys").header(header::COOKIE, &session).json(&rotate),
            StatusCode::FORBIDDEN, "customer_forbidden").await;
        expect_error(site.post("keys").header(header::COOKIE, &other)
            .header("x-relay-csrf", their_account["csrf_token"].as_str().unwrap()).json(&rotate),
            StatusCode::NOT_FOUND, "not_found").await;
        let (left, right) = tokio::join!(data(create(&rotate)), data(create(&rotate)));
        let (rotated, replay) = if left.get("secret").is_some() { (left, right) } else { (right, left) };
        assert!(rotated["secret"].is_string() && rotated["secret"] != issued["secret"]);
        let mut expected = edited.clone();
        expected["key"]["operation_id"] = rotate["operation_id"].clone();
        assert_eq!(rotated["key"], expected["key"]);
        assert_eq!(replay, expected);
        assert_eq!(data(get("keys")).await["keys"], json!([expected["key"]]));
        assert_eq!(data(create(&command)).await, edited);
        let mut stale = rotate.clone();
        stale["operation_id"] = json!(Uuid::new_v4());
        expect_error(create(&stale), StatusCode::CONFLICT, "key_conflict").await;
        stale["expected_operation_id"] = rotate["operation_id"].clone();
        let second = data(create(&stale)).await;
        assert!(second["secret"].is_string() && second["secret"] != rotated["secret"]);
        assert_eq!(data(create(&rotate)).await, expected);
        for op in [&command["operation_id"], &rotate["operation_id"], &stale["operation_id"]] {
            let path = format!("keys?operation_id={}", op.as_str().unwrap());
            let mut masked = edited["key"].clone();
            masked["operation_id"] = op.clone();
            assert_eq!(data(get(&path)).await["keys"], json!([masked]));
        }
        assert_eq!(data(get("keys")).await["keys"], json!([second["key"]]));
        let unlimited = data(adjust(json!({"expected_revision":"1","monthly_limit_micro_usd":null}))).await;
        assert_eq!(unlimited["key"]["monthly_limit_micro_usd"], Value::Null);
        let cleared = data(change(json!({"expected_revision":"1","allowed_models":null}))).await;
        assert_eq!(cleared["key"]["allowed_models"], Value::Null);
        assert_eq!(cleared["key"]["model_policy_revision"], "2");
    }).await;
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
        assert_eq!(
            data(start(json!({"hours":720}))).await["report_id"],
            report_id
        );
        assert_ne!(
            data(start(json!({"hours":720,"refresh":true}))).await["report_id"],
            report_id
        );
        let summary = format!("usage/reports/{report_id}");
        let requests = format!("usage/requests?report={report_id}");
        let export = format!("{summary}/csv");
        let diagnostics = format!("{summary}/json");
        let get = |path: &str, session: &str| site.get(path).header(header::COOKIE, session);
        let live = data(start(json!({"hours":720,"live":true}))).await;
        let live_id = live["report_id"].as_str().unwrap();
        let pin = format!("usage/reports/{live_id}/pin");
        assert_eq!(
            site.post(&pin).header(header::COOKIE, &session).send().await.unwrap().status(),
            StatusCode::FORBIDDEN,
        );
        assert_eq!(
            data(site.post(&pin).header(header::COOKIE, &session)
                .header("x-relay-csrf", account["csrf_token"].as_str().unwrap())).await["report_id"],
            live_id,
        );
        let reads = [
            ("models", "items"),
            ("wallet/entries", "items"),
            ("wallet/entries?hours=720", "items"),
            ("models/status", "items"),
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
        let diagnostic = get(&diagnostics, &session).send().await.unwrap();
        assert_eq!(diagnostic.status(), StatusCode::OK);
        assert_eq!(diagnostic.headers()[header::CONTENT_DISPOSITION], "attachment; filename=\"relay-usage.json\"");
        let diagnostic: Value = diagnostic.json().await.unwrap();
        assert_eq!(diagnostic["scope"], "customer");
        assert_eq!(diagnostic["requests"], json!([]));
        expect_error(get(&diagnostics, &unknown_session), StatusCode::UNAUTHORIZED, "customer_unauthorized").await;
        expect_error(get("usage/updates", &unknown_session), StatusCode::UNAUTHORIZED, "customer_unauthorized").await;
        let mut stream = get("usage/updates", &session).send().await.unwrap();
        assert_eq!(stream.status(), StatusCode::OK);
        assert_eq!(stream.headers()[header::CONTENT_TYPE], "text/event-stream");
        assert_eq!(stream.headers()[header::CACHE_CONTROL], "no-store");
        async fn signal(stream: &mut reqwest::Response) {
            let mut buffer = Vec::new();
            while let Some(bytes) = stream.chunk().await.unwrap() {
                buffer.extend_from_slice(&bytes);
                if String::from_utf8_lossy(&buffer).contains("event: usage\ndata: 1\n\n") {
                    return;
                }
            }
            panic!("usage signal missing");
        }
        signal(&mut stream).await; // The listener's first subscription is ready.
        sqlx::query("SELECT pg_notify('relay_usage_changed',relay_hosted.usage_signal_scope($1))")
            .bind(account["workspace_id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .execute(boot).await.unwrap();
        signal(&mut stream).await;
        drop(stream);
        for (path, code) in [
            (format!("usage/reports/{}", Uuid::new_v4()), "report_not_found"),
            (format!("payments/{}", Uuid::new_v4()), "not_found"),
            ("account/sessions".into(), "not_found"),
        ] {
            expect_error(get(&path, &session), StatusCode::NOT_FOUND, code).await;
        }
        expect_error(
            site.client
                .delete(format!("{}{API}/account/sessions/{}", site.url, Uuid::new_v4()))
                .header(header::COOKIE, &session)
                .header(header::ORIGIN, &site.url)
                .header("x-relay-csrf", account["csrf_token"].as_str().unwrap()),
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await;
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
        assert_eq!(data(get("account/setup", &session)).await["workspace_id"], account["workspace_id"]);
        assert_eq!(last_seen().await.unwrap(), seen);
        for path in ["models", "models/status", "models/status?hours=168"] {
            assert!(data(get(path, &session)).await["items"].is_array(), "{path}");
            assert_eq!(last_seen().await.unwrap(), seen, "{path} extended idle time");
        }
        sqlx::query("UPDATE relay_hosted.customer_sessions SET last_seen_at=now()-interval '31 minutes'")
            .execute(boot).await.unwrap();
        for path in ["account/setup", "models", "models/status"] {
            expect_error(get(path, &session), StatusCode::UNAUTHORIZED, "customer_unauthorized").await;
        }
        sqlx::query("UPDATE relay_hosted.customer_sessions SET last_seen_at=$1::text::timestamptz")
            .bind(&seen).execute(boot).await.unwrap();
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
