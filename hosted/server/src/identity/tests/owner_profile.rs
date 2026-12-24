use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_profile_callback_shares_customer_profile_but_requires_owner_totp() {
    serve_fixture(
        async |state, boot, owner| {
            db::enable_runtime_workspace(boot, &state.origin)
                .await
                .unwrap();
            let (admin, session, csrf, totp) =
                crate::auth::profile_owner_fixture(boot, &state.origin, owner).await;
            state.auth = Some(admin);
            (session, csrf, totp)
        },
        async |site, _, _, _, _, (owner, csrf, totp)| {
            let edge = "Windows Chrome/100 Edg/114";
            let get = |path: &str, session: &str| site.get(path).header(header::COOKIE, session);
            let post = |path: &str, session: &str| {
                site.post(path)
                    .header(header::COOKIE, session)
                    .header("X-Relay-CSRF", &csrf)
            };
            let customer = site.sign_in("google", "existing-customer").await;
            let customer = cookie(&customer, SESSION);
            let account = site.account(&customer).await;
            assert_eq!(
                get("admin/profile", &customer)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
            for (method, subject) in [
                ("google", "existing-customer"),
                ("telegram", "same-operator"),
            ] {
                let attempt = site
                    .start_with_query(method, Some((&owner, &csrf)), "?purpose=owner-link")
                    .await;
                let result = site.callback(method, &attempt, subject).await;
                let confirmation = location(&result)
                    .strip_prefix("/admin/profile?login_link=finish&link_confirmation=")
                    .and_then(|id| Uuid::try_parse(id).ok())
                    .expect("valid link confirmation");
                let ticket = cookie(&result, confirmation::COOKIE);
                let finish =
                    format!("admin/profile/login-methods/finish?confirmation={confirmation}");
                assert_eq!(
                    post(&finish, &owner).send().await.unwrap().status(),
                    StatusCode::CONFLICT,
                    "the initiating browser must present the proof cookie"
                );
                let confirmed = post(&finish, &format!("{owner}; {ticket}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(confirmed.status(), StatusCode::OK);
                assert_eq!(
                    confirmed.json::<Value>().await.unwrap()["data"]["linked"],
                    method
                );
            }
            let cabinet = post("admin/profile/cabinet", &owner).send().await.unwrap();
            assert_eq!(cabinet.status(), StatusCode::OK);
            let from_owner = cookie(&cabinet, SESSION);
            assert_eq!(
                site.account(&from_owner).await["workspace_id"],
                account["workspace_id"]
            );

            let attempt = site
                .start_with_query("telegram", None, "?purpose=owner-sign-in")
                .await;
            let second = site.callback("telegram", &attempt, "same-operator").await;
            assert_eq!(location(&second), "/admin/login?identity=profile-code");
            assert!(
                second
                    .headers()
                    .get_all(header::SET_COOKIE)
                    .iter()
                    .all(|value| !value.as_bytes().starts_with(b"__Host-relay_admin="))
            );
            let ticket = cookie(&second, "__Host-relay_admin_attempt");
            let code = totp
                .generate(UNIX_EPOCH.elapsed().unwrap().as_secs())
                .to_string();
            let verified = site
                .post("auth/admin/second-factor/verify")
                .header(header::COOKIE, &ticket)
                .header(header::USER_AGENT, edge)
                .header("x-relay-client", "desktop")
                .json(&json!({"code":code}))
                .send()
                .await
                .unwrap();
            assert_eq!(verified.status(), StatusCode::OK);
            let session = cookie(&verified, "__Host-relay_admin");
            assert_eq!(
                get("admin/profile", &session)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
            assert_eq!(
                get("account", &session).send().await.unwrap().status(),
                StatusCode::UNAUTHORIZED
            );

            let response = get("admin/profile/sessions", &owner)
                .header(header::USER_AGENT, edge)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let data = response.json::<Value>().await.unwrap();
            let owners: Vec<_> = data["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|session| session["scope"] == "owner")
                .collect();
            assert_eq!(owners.len(), 2);
            for session in owners {
                let device = &session["device"];
                assert_eq!(device["browser"], "edge");
                assert_eq!(device["platform"], "windows");
                if session["current"] == true {
                    assert!(device.get("client").is_none());
                } else {
                    assert_eq!(device["client"], "desktop");
                }
            }
        },
    )
    .await;
}
