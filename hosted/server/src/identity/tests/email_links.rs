use super::*;

const BEGIN: &str = "auth/customer/email/begin";
const CALLBACK: &str = "auth/customer/email/callback";

struct EmailLink {
    token: String,
    cookie: String,
}

impl EmailLink {
    async fn from_response(response: reqwest::Response) -> Self {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let cookie = cookie(&response, ATTEMPT);
        let data = response.json::<Value>().await.unwrap();
        assert_eq!(data["data"]["sent"], true);
        let preview = &data["data"]["preview"];
        let url = Url::parse(preview["url"].as_str().unwrap()).unwrap();
        assert_eq!(url.path(), "/login/email");
        assert_eq!(url.query(), None);
        let html = preview["html"].as_str().unwrap();
        assert!(html.contains(&format!("href=\"{url}\"")));
        let token = url.fragment().unwrap().to_owned();
        assert!(decode_state(&token).is_some());
        Self { token, cookie }
    }

    fn confirm(&self, site: &Site) -> reqwest::RequestBuilder {
        self.confirm_in(site, None)
    }

    fn confirm_in(&self, site: &Site, session: Option<&str>) -> reqwest::RequestBuilder {
        site.post(CALLBACK)
            .header(
                header::COOKIE,
                session.map_or_else(|| self.cookie.clone(), |s| format!("{s}; {}", self.cookie)),
            )
            .json(&json!({"token": &self.token}))
    }
}

fn begin(site: &Site, email: &str, query: &str) -> reqwest::RequestBuilder {
    site.post(&format!("{BEGIN}{query}"))
        .json(&json!({"email": email, "locale": "ru"}))
}

async fn destination(response: reqwest::Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    response.json::<Value>().await.unwrap()["data"]["continue_to"]
        .as_str()
        .unwrap()
        .into()
}

async fn with_email_site(check: impl AsyncFnOnce(&Site, &PgPool)) {
    with_configured_site(
        |customer| {
            customer.email = Some(
                email::Email::configured(
                    &email::Settings::Preview,
                    None,
                    &[45; 32],
                    customer.binding(),
                )
                .unwrap(),
            );
        },
        async |site, boot, _, _, _| {
            db::enable_runtime_workspace(boot, &site.url).await.unwrap();
            check(site, boot).await;
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn native_email_creates_a_cabinet_only_after_confirmation_and_keeps_referral() {
    with_email_site(async |site, boot| {
        let config = site.get("public/config").send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(config["data"]["email_preview"], true);
        assert!(config["data"]["login_methods"].as_array().unwrap().contains(&json!("email")));
        let inviter = site.sign_in("google", "first").await;
        let inviter = cookie(&inviter, SESSION);
        let invite = site.get("account/referrals").header(header::COOKIE, &inviter).send().await.unwrap()
            .json::<Value>().await.unwrap();
        let query = format!("?ref={}&next=keys", invite["data"]["code"].as_str().unwrap());

        for address in ["a@example.com", "a,b@example.test"] {
            let rejected = begin(site, address, &query).send().await.unwrap();
            assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
            assert!(!rejected.headers().contains_key(header::SET_COOKIE));
        }
        let wrong_origin = begin(site, "Alex@example.test", &query)
            .header(header::ORIGIN, "https://elsewhere.example.test").send().await.unwrap();
        assert_eq!(wrong_origin.status(), StatusCode::FORBIDDEN);

        let response = begin(site, "Alex@EXAMPLE.TEST", &query).send().await.unwrap();
        let link = EmailLink::from_response(response).await;
        let prefetched = site.get(CALLBACK).header(header::COOKIE, &link.cookie).send().await.unwrap();
        assert_eq!(prefetched.status(), StatusCode::METHOD_NOT_ALLOWED);
        let another_browser = site.post(CALLBACK).json(&json!({"token": &link.token})).send().await.unwrap();
        assert_eq!(another_browser.status(), StatusCode::GONE);
        let wrong_token = site.post(CALLBACK).header(header::COOKIE, &link.cookie)
            .json(&json!({"token": "23".repeat(32)})).send().await.unwrap();
        assert_eq!(wrong_token.status(), StatusCode::GONE);
        let limited = begin(site, "alex@example.test", &query).send().await.unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(!limited.headers().contains_key(header::SET_COOKIE));
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.workspaces").fetch_one(boot).await.unwrap(), 1);

        let signed_in = link.confirm(site).send().await.unwrap();
        let session = cookie(&signed_in, SESSION);
        assert_eq!(destination(signed_in).await, "/app/keys");
        let account = site.account(&session).await;
        assert_eq!(account["display_name"], "Alex");
        assert!(account["password_reset_url"].is_null());
        let referrals = site.get("account/referrals").header(header::COOKIE, &session).send().await.unwrap()
            .json::<Value>().await.unwrap();
        assert_eq!(referrals["data"]["welcome"]["bonus_bps"], 500);
        assert_eq!(link.confirm(site).send().await.unwrap().status(), StatusCode::GONE);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.workspaces").fetch_one(boot).await.unwrap(), 2);

        // A mode change fences in-flight proofs; the next link reflects the current mode.
        let response = begin(site, "stale@example.test", "").send().await.unwrap();
        let stale = EmailLink::from_response(response).await;
        sqlx::query("UPDATE relay_hosted.service_control SET mode='maintenance',qualification_scope_ref=NULL,revision=revision+1")
            .execute(boot).await.unwrap();
        assert_eq!(destination(stale.confirm(site).send().await.unwrap()).await, "/login#expired");
        let response = begin(site, "closed@example.test", "").send().await.unwrap();
        let closed = EmailLink::from_response(response).await;
        let closed = closed.confirm(site).send().await.unwrap();
        assert!(!closed.headers().contains_key(header::SET_COOKIE));
        assert_eq!(destination(closed).await, "/login#registration-closed");

        tokio::time::sleep(Duration::from_secs(30)).await;
        let response = begin(site, "Alex@example.test", "").send().await.unwrap();
        let repeat = EmailLink::from_response(response).await;
        let signed_in = repeat.confirm(site).send().await.unwrap();
        let session = cookie(&signed_in, SESSION);
        assert_eq!(destination(signed_in).await, "/app/overview");
        assert_eq!(site.account(&session).await["workspace_id"], account["workspace_id"]);
    }).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn email_linking_keeps_the_existing_account_and_its_second_factor() {
    with_email_site(async |site, boot| {
        let session = cookie(&site.sign_in("telegram", "first").await, SESSION);
        let account = site.account(&session).await;
        let csrf = account["csrf_token"].as_str().unwrap();
        let request = || begin(site, "link@example.test", "?purpose=link").header(header::COOKIE, &session);
        let missing_csrf = request().send().await.unwrap();
        assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);
        let response = request().header("x-relay-csrf", csrf).send().await.unwrap();
        let proof = EmailLink::from_response(response).await;
        let response = proof.confirm(site).send().await.unwrap();
        let ticket = cookie(&response, "__Host-relay_customer_link");
        let return_to = destination(response).await;
        let id = return_to.strip_prefix("/app/profile?login_link=finish&link_confirmation=").unwrap()
            .strip_suffix("#security").unwrap().parse().unwrap();
        let linked = site.finish_link(&session, csrf, &ticket, id).await;
        assert_eq!(linked.status(), StatusCode::OK);
        assert_eq!(linked.json::<Value>().await.unwrap()["data"]["linked"], "email");
        assert_eq!(site.get("account/login-methods").header(header::COOKIE, &session).send().await.unwrap()
            .json::<Value>().await.unwrap()["data"]["linked"], json!(["email", "telegram"]));

        sqlx::query("INSERT INTO relay_hosted.customer_totp(user_id,factor_id,seed,last_step)
            SELECT owner_user_id,gen_random_uuid(),decode(repeat('61',32),'hex'),0 FROM relay_hosted.workspaces")
            .execute(boot).await.unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
        let response = begin(site, "link@example.test", "?next=keys").send().await.unwrap();
        let link = EmailLink::from_response(response).await;
        let response = link.confirm(site).send().await.unwrap();
        let headers = response.headers();
        assert!(headers.get_all(header::SET_COOKIE).iter().any(|value|
            value.to_str().is_ok_and(|value| value.starts_with(totp::CHALLENGE))));
        assert_eq!(destination(response).await, "/login?next=keys#totp");
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.workspaces").fetch_one(boot).await.unwrap(), 1);
    }).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn totp_prioritizes_email_and_only_delivers_to_the_linked_mailbox() {
    with_email_site(async |site, boot| {
        let google = cookie(&site.sign_in("google", "first").await, SESSION);
        let csrf_google = site.account(&google).await["csrf_token"].as_str().unwrap().to_owned();
        let response = begin(site, "linked@example.test", "?purpose=link")
            .header(header::COOKIE, &google).header("x-relay-csrf", &csrf_google).send().await.unwrap();
        let link = EmailLink::from_response(response).await;
        let result = link.confirm(site).send().await.unwrap();
        let ticket = cookie(&result, confirmation::COOKIE);
        let url = destination(result).await;
        let id = url.strip_prefix("/app/profile?login_link=finish&link_confirmation=").unwrap()
            .strip_suffix("#security").unwrap().parse().unwrap();
        assert_eq!(site.finish_link(&google, &csrf_google, &ticket, id).await.status(), StatusCode::OK);

        let native = EmailLink::from_response(begin(site, "native@example.test", "").send().await.unwrap()).await;
        let response = native.confirm(site).send().await.unwrap();
        let native = cookie(&response, SESSION);
        assert_eq!(destination(response).await, "/app/overview");
        let csrf_native = site.account(&native).await["csrf_token"].as_str().unwrap().to_owned();
        let recipients = || sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM relay_hosted.customer_login_methods WHERE mail_recipient IS NOT NULL")
            .fetch_one(boot);
        assert_eq!(recipients().await.unwrap(), 2);

        sqlx::query("UPDATE relay_hosted.customer_login_methods SET mail_recipient=NULL
            WHERE method='email' AND subject_digest<>proof_digest").execute(boot).await.unwrap();
        let legacy = totp_proofs::begin(site, &google, &csrf_google, json!({"locale":"ru"})).send().await.unwrap();
        assert_eq!(legacy.json::<Value>().await.unwrap()["data"]["address_required"], true);
        let wrong = totp_proofs::begin(site, &google, &csrf_google,
            json!({"locale":"ru","email":"native@example.test"})).send().await.unwrap();
        assert_eq!(wrong.status(), StatusCode::CONFLICT);
        assert!(!wrong.headers().contains_key(header::SET_COOKIE));
        assert_eq!(wrong.json::<Value>().await.unwrap()["error"]["code"], "customer_totp_email_mismatch");

        tokio::time::sleep(Duration::from_secs(30)).await;
        for (session, csrf, email) in [(&native, &csrf_native, None), (&google, &csrf_google, Some("linked@example.test"))] {
            let response = totp_proofs::begin(site, session, csrf, json!({"locale":"ru","email":email}))
                .send().await.unwrap();
            let link = EmailLink::from_response(response).await;
            assert!(link.token.starts_with(TOTP_STATE));
            assert_eq!(link.confirm(site).send().await.unwrap().status(), StatusCode::GONE);
            let response = link.confirm_in(site, Some(session)).send().await.unwrap();
            let ticket = cookie(&response, confirmation::COOKIE);
            let id = totp_proofs::confirmation(&destination(response).await);
            assert_eq!(totp_proofs::prepare(site, session, csrf, &ticket, id).send().await.unwrap().status(), StatusCode::OK);
            assert_eq!(link.confirm_in(site, Some(session)).send().await.unwrap().status(), StatusCode::GONE);
        }
        assert_eq!(recipients().await.unwrap(), 2);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.customer_sessions")
            .fetch_one(boot).await.unwrap(), 2);
    }).await;
}
