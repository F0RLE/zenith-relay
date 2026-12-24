use super::*;

pub(super) fn begin(
    site: &Site,
    session: &str,
    csrf: &str,
    body: Value,
) -> reqwest::RequestBuilder {
    site.post("account/totp/begin")
        .header(header::COOKIE, session)
        .header("x-relay-csrf", csrf)
        .json(&body)
}

pub(super) fn prepare(
    site: &Site,
    session: &str,
    csrf: &str,
    ticket: &str,
    confirmation: Uuid,
) -> reqwest::RequestBuilder {
    site.post("account/totp/prepare")
        .header(header::COOKIE, format!("{session}; {ticket}"))
        .header("x-relay-csrf", csrf)
        .json(&json!({"confirmation":confirmation}))
}

pub(super) fn confirmation(url: &str) -> Uuid {
    url.strip_prefix("/app/profile?totp=finish&totp_confirmation=")
        .and_then(|value| value.strip_suffix("#security"))
        .and_then(|id| Uuid::try_parse(id).ok())
        .expect("2FA confirmation redirect")
}

async fn start(site: &Site, session: &str, csrf: &str, method: &str) -> Attempt {
    let response = begin(site, session, csrf, json!({"locale":"en"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let cookie = cookie(&response, ATTEMPT);
    let data = response.json::<Value>().await.unwrap();
    let url = Url::parse(data["data"]["authorization_url"].as_str().unwrap()).unwrap();
    let mut params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(
        params["redirect_uri"],
        format!("{}{API}/auth/customer/{method}/callback", site.url)
    );
    assert_eq!(params["code_challenge_method"], "S256");
    let state = params.remove("state").unwrap();
    assert!(state.starts_with(TOTP_STATE));
    Attempt {
        state,
        challenge: params.remove("code_challenge").unwrap(),
        nonce: params.remove("nonce"),
        cookie,
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn totp_uses_linked_provider_and_fences_wrong_account_and_replay() {
    with_control_site(async |site, boot, _, _, _| {
        db::enable_runtime_workspace(boot, &site.url).await.unwrap();
        let session = cookie(&site.sign_in("telegram", "first").await, SESSION);
        let account = site.account(&session).await;
        let csrf = account["csrf_token"].as_str().unwrap();
        let other = cookie(&site.sign_in("google", "verified-email-only").await, SESSION);
        let other_account = site.account(&other).await;
        let other_csrf = other_account["csrf_token"].as_str().unwrap();
        let no_csrf = begin(site, &session, &"00".repeat(32), json!({"locale":"en"})).send().await.unwrap();
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
        let direct = prepare(site, &session, csrf, "", Uuid::new_v4()).send().await.unwrap();
        assert_eq!(direct.status(), StatusCode::CONFLICT);

        let telegram = start(site, &session, csrf, "telegram").await;
        let expired = site.get("auth/customer/telegram/callback")
            .query(&[("state", telegram.state.as_str()), ("error", "access_denied")]).send().await.unwrap();
        assert_eq!(location(&expired), "/app/profile?totp=expired#security");
        let cancelled = site.get("auth/customer/telegram/callback")
            .header(header::COOKIE, &telegram.cookie)
            .query(&[("state", telegram.state.as_str()), ("error", "access_denied")]).send().await.unwrap();
        assert_eq!(location(&cancelled), "/app/profile?totp=denied#security");
        assert!(!cancelled.headers().contains_key(header::SET_COOKIE));
        assert_eq!(location(&site.callback("telegram", &telegram, "first").await), "/app/profile?totp=expired#security");

        let telegram = start(site, &session, csrf, "telegram").await;
        let verified = site.callback("telegram", &telegram, "first").await;
        let ticket = cookie(&verified, confirmation::COOKIE);
        let id = confirmation(location(&verified));
        assert_eq!(prepare(site, &session, csrf, &ticket, id).send().await.unwrap().status(), StatusCode::OK);

        let linked = site.callback("google", &site.start("google", Some((&session, csrf))).await, "first").await;
        let (link_ticket, link_id) = link_receipt(&linked);
        let misused = prepare(site, &session, csrf, &link_ticket, link_id).send().await.unwrap();
        assert_eq!(misused.status(), StatusCode::CONFLICT);
        assert_eq!(site.finish_link(&session, csrf, &link_ticket, link_id).await.status(), StatusCode::OK);

        sqlx::query("UPDATE relay_hosted.customer_sessions SET created_at=clock_timestamp()-interval '20 minutes'")
            .execute(boot).await.unwrap();
        let google = start(site, &session, csrf, "google").await;
        let wrong_account = site.callback("google", &google, "verified-email-only").await;
        let ticket = cookie(&wrong_account, confirmation::COOKIE);
        let id = confirmation(location(&wrong_account));
        let rejected = prepare(site, &session, csrf, &ticket, id).send().await.unwrap();
        assert_eq!(rejected.status(), StatusCode::CONFLICT);
        assert_eq!(rejected.json::<Value>().await.unwrap()["error"]["code"], "customer_totp_wrong_account");

        let google = start(site, &session, csrf, "google").await;
        let verified = site.callback("google", &google, "first").await;
        let ticket = cookie(&verified, confirmation::COOKIE);
        let id = confirmation(location(&verified));
        assert_eq!(site.finish_link(&session, csrf, &ticket, id).await.status(), StatusCode::CONFLICT);
        assert_eq!(prepare(site, &other, other_csrf, &ticket, id).send().await.unwrap().status(), StatusCode::CONFLICT);
        let prepared = prepare(site, &session, csrf, &ticket, id).send().await.unwrap();
        assert_eq!(prepared.status(), StatusCode::OK);
        assert!(prepared.headers().get_all(header::SET_COOKIE).iter().all(|cookie|
            !cookie.to_str().unwrap().starts_with(&format!("{SESSION}="))));
        let enrollment = prepared.json::<Value>().await.unwrap();
        assert_eq!(enrollment["data"]["secret"].as_str().unwrap().len(), 32);
        assert_eq!(prepare(site, &session, csrf, &ticket, id).send().await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(site.account(&session).await["workspace_id"], account["workspace_id"]);
        let methods = site.get("account/login-methods").header(header::COOKIE, &session).send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(methods["data"]["recent_login"], false);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.customer_sessions")
            .fetch_one(boot).await.unwrap(), 2);
    }).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn totp_does_not_use_unconfigured_or_unlinked_methods() {
    with_configured_site(
        |customer| customer.providers.retain(|p| p.route() == "google"),
        async |site, boot, _, _, _| {
            db::enable_runtime_workspace(boot, &site.url).await.unwrap();
            let session = cookie(&site.sign_in("google", "first").await, SESSION);
            let account = site.account(&session).await;
            let csrf = account["csrf_token"].as_str().unwrap();
            sqlx::query("UPDATE relay_hosted.customer_login_methods SET method='telegram' WHERE method='google'")
                .execute(boot).await.unwrap();
            let rejected = begin(site, &session, csrf, json!({"locale":"en"})).send().await.unwrap();
            assert_eq!(rejected.status(), StatusCode::CONFLICT);
            assert_eq!(rejected.json::<Value>().await.unwrap()["error"]["code"], "customer_totp_no_method");
        },
    ).await;
}
