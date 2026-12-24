use super::*;

type Step = (&'static str, &'static str, u16, Value);

fn child(provider: Provider, token: &str, ttl: u64) -> Vec<Step> {
    if provider == Provider::Copilot {
        vec![
            ("api.github.com", "GET /user", 200, json!({"id":42})),
            (
                "api.github.com",
                "GET /copilot_internal/v2/token",
                200,
                json!({"token":token,"expires_at":crate::unix_time_ms()/1000 + ttl,
                    "endpoints":{"api":"https://api.individual.githubcopilot.com"}}),
            ),
        ]
    } else {
        vec![(
            "api.meta.ai",
            "POST /muse-code/key",
            200,
            json!({"api_key":token,"expires_in":ttl,"base_url":"https://api.meta.ai/v1",
                "is_subs_active":true,"require_payment":false}),
        )]
    }
}

async fn initial(app: &Application, parent: &str) -> StoredGrant {
    let (http, peer) = auth_fixture::peer(child(app.provider, "old-child", 80)).await;
    let grant = exchange::complete(app, &http, "slot", tokens(app.provider, parent), None)
        .await
        .unwrap()
        .unwrap();
    let sent = peer.await.unwrap();
    assert!(sent.iter().all(|req| req.headers.contains(parent)));
    grant
}

#[tokio::test]
async fn muse_rejected_child_is_fenced_across_restart_even_with_a_longer_expiry() {
    for host in [Access::Hosted, Access::Desktop] {
        let app = app(Provider::MuseCode, host);
        let old = initial(&app, "dca:fixture").await;
        let expiry = old.expires_at_ms();
        let rejection = MuseRejection::for_child(old.token("slot", &app).unwrap()).unwrap();
        let pending = rejection.defer(old).unwrap();
        let expected = if host == Access::Desktop {
            expiry
        } else {
            PENDING_MUSE_KEY
        };
        let raw = pending.encode().unwrap();
        assert!(!raw.contains("old-child"));
        let reopen = |data: &str| StoredGrant::read(app.provider, "slot", expected, data).unwrap();
        for repeated in [true, false] {
            let mut saved = reopen(&raw);
            assert!(saved.needs_muse_recovery());
            assert!(saved.token("slot", &app).is_none());
            assert_eq!(json!(saved.info())["renewalState"], "pending_key");
            let marker = saved.begin_renewal(&app).unwrap();
            assert!(!reopen(&marker).needs_muse_recovery());
            let token = if repeated { "old-child" } else { "new-child" };
            let (http, peer) = auth_fixture::peer(child(app.provider, token, 3600)).await;
            let result = saved.renew(&app, &http).await;
            assert_eq!(peer.await.unwrap().len(), 1);
            if repeated {
                assert_eq!(result.err(), Some(RenewalError::Rejected));
            } else {
                let grant = result.unwrap();
                assert!(grant.completes_renewal(&reopen(&marker)));
                assert!(!grant.encode().unwrap().contains("rejected_child"));
                assert!(rejection.defer(grant).is_none());
            }
        }
    }
}

#[tokio::test]
async fn muse_deferred_grants_survive_restart_without_a_bearer_or_background_mint() {
    for host in [Access::Desktop, Access::Hosted] {
        let mut app = app(Provider::MuseCode, host);
        app.login_mode = LoginMode::MuseDeferred;
        let (http, peer) = auth_fixture::peer(vec![]).await;
        let parent = tokens(app.provider, "dca:pending");
        let original = exchange::complete(&app, &http, "slot", parent, None)
            .await
            .unwrap()
            .unwrap();
        assert!(peer.await.unwrap().is_empty());
        let raw = original.encode().unwrap();
        let reopen = |slot: &str| StoredGrant::read(app.provider, "slot", PENDING_MUSE_KEY, slot);
        let mut saved = reopen(&raw).unwrap();
        assert!(saved.can_store_pending("slot", &app));
        assert!(!saved.can_store_pending("other", &app));
        assert!(saved.token("slot", &app).is_none());
        let info = json!(saved.info());
        assert_eq!(info["renewalState"], "pending_key");
        assert!(info["expiresAtMs"].is_null());
        assert!(!info.to_string().contains("dca:"));
        let mut tampered: Value = serde_json::from_str(&raw).unwrap();
        tampered["parent"] = Value::Null;
        assert!(reopen(&tampered.to_string()).is_none());
        let marker = saved.begin_renewal(&app).unwrap();
        let fenced = reopen(&marker).unwrap();
        assert!(!fenced.can_renew());
        assert_eq!(json!(fenced.info())["renewalState"], "unconfirmed");
        let (http, peer) = auth_fixture::peer(child(app.provider, "verified", 3600)).await;
        let ready = saved.renew(&app, &http).await.unwrap();
        assert_eq!(peer.await.unwrap().len(), 1);
        assert!(ready.completes_renewal(&fenced));
        assert!(ready.token("slot", &app).unwrap().ends_with(":verified"));
        assert!(!ready.replaces_muse(&original, &app));
        app.login_mode = LoginMode::MuseReplace;
        assert!(ready.replaces_muse(&original, &app));
        app.client_id = "other-client".into();
        assert!(!ready.replaces_muse(&original, &app));
    }
}

#[tokio::test]
async fn copilot_rebind_requires_fresh_identity_and_exact_approved_origin() {
    let provider = Provider::Copilot;
    let target = "https://api.business.githubcopilot.com";
    for host in [Access::Desktop, Access::Hosted] {
        let app = app(provider, host);
        let original = initial(&app, "gho_fixture").await;
        for (id, source, allowed) in [
            (42, "slot", true),
            (43, "slot", false),
            (42, "other", false),
        ] {
            let mut steps = child(provider, "new-child", 3600);
            steps[0].3["id"] = json!(id);
            steps[1].3["endpoints"]["api"] = json!(target);
            let (http, peer) = auth_fixture::peer(steps).await;
            let fresh = exchange::complete(&app, &http, source, tokens(provider, "gho_new"), None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(peer.await.unwrap().len(), 2);
            assert!(!fresh.same_principal(&original));
            assert_eq!(fresh.rebinds_copilot(&original, &app, target), allowed);
            assert!(!fresh.rebinds_copilot(&original, &app, "https://api.githubcopilot.com"));
            assert!(!fresh.rebinds_copilot(&fresh, &app, target));
        }
    }
}

#[tokio::test]
async fn copilot_grants_pin_each_account_origin_across_all_wires_and_renewal() {
    let provider = Provider::Copilot;
    let steps = |api: &str, ttl| {
        let mut replies = child(provider, "fixture-execution", ttl);
        replies[1].3["endpoints"]["api"] = json!(api);
        replies
    };
    for host in [Access::Desktop, Access::Hosted] {
        let app = app(provider, host);
        for route in provider.routes() {
            let (http, peer) = auth_fixture::peer(steps(route.base_url, 80)).await;
            let initial =
                exchange::complete(&app, &http, "slot", tokens(provider, "gho_test"), None)
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(peer.await.unwrap().len(), 2);
            let raw = initial.encode().unwrap();
            for other in provider.routes() {
                let same = other.base_url == route.base_url;
                let mut saved =
                    StoredGrant::read(provider, "slot", initial.expires_at_ms(), &raw).unwrap();
                for &wire in other.upstream {
                    let target = other.hosted_endpoint(wire).unwrap();
                    assert_eq!(saved.accepts_hosted_endpoint(&target), same, "{target}");
                    assert_eq!(
                        provider.accepts_wire(
                            saved.token("slot", &app).unwrap(),
                            other.base_url,
                            wire
                        ),
                        same
                    );
                }
                saved.begin_renewal(&app).unwrap();
                let (http, peer) = auth_fixture::peer(steps(other.base_url, 3600)).await;
                assert_eq!(saved.renew(&app, &http).await.is_ok(), same);
                assert_eq!(peer.await.unwrap().len(), 2);
            }
        }
    }
}

#[tokio::test]
async fn secondary_grants_reopen_and_reissue_only_for_the_claimant() {
    for (provider, secret) in [
        (Provider::Copilot, "gho_fixture"),
        (Provider::MuseCode, "dca:fixture"),
    ] {
        for host in [Access::Desktop, Access::Hosted] {
            let app = app(provider, host);
            let old = initial(&app, secret).await;
            let raw = old.encode().unwrap();
            assert!(!raw.contains("original-refresh"));
            let reopen = |raw: &str| StoredGrant::read(provider, "slot", old.expires_at_ms(), raw);
            let mut saved = reopen(&raw).unwrap();
            let marker = saved.begin_renewal(&app).unwrap();
            let (http, peer) = auth_fixture::peer(child(provider, "new-child", 1800)).await;
            let replay = reopen(&marker).unwrap();
            assert!(replay.token("slot", &app).is_none());
            assert_eq!(
                replay.renew(&app, &http).await.err(),
                Some(RenewalError::Rejected)
            );
            let renewed = saved.renew(&app, &http).await.unwrap();
            assert!(renewed.completes_renewal(&reopen(&marker).unwrap()));
            let sent = peer.await.unwrap();
            assert!(sent.iter().all(|req| req.headers.contains(secret)));
            assert_eq!(
                bearer(renewed.token("slot", &app).unwrap()),
                Some((provider, "new-child"))
            );
            assert!(!json!(renewed.info()).to_string().contains(secret));
            let mut slot: Value = serde_json::from_str(&renewed.encode().unwrap()).unwrap();
            let original: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(slot["parent"], original["parent"]);
            assert!(slot["parent"]["expires_at_ms"].as_u64().unwrap() < renewed.expires_at_ms());
            let read = |slot: &Value| {
                StoredGrant::read(provider, "slot", renewed.expires_at_ms(), &slot.to_string())
            };
            slot["parent"]["expires_at_ms"] = json!(1);
            let mut expired = read(&slot).unwrap();
            assert!(expired.token("slot", &app).is_some());
            assert!(!expired.can_renew() && expired.begin_renewal(&app).is_err());
            slot["parent"]["token"] = json!("foreign");
            assert!(read(&slot).is_none());
            slot.as_object_mut().unwrap().remove("parent");
            let mut legacy = read(&slot).unwrap();
            assert!(legacy.token("slot", &app).is_some());
            assert!(!legacy.has_renewal() && legacy.begin_renewal(&app).is_err());
        }
    }
}

#[tokio::test]
async fn replacement_rechecks_owner_destination_and_muse_entitlement() {
    for case in [
        "other-owner",
        "other-endpoint",
        "inactive",
        "payment",
        "parent-as-child",
    ] {
        let (p, parent) = if case.starts_with("other") {
            (Provider::Copilot, "gho_fixture")
        } else {
            (Provider::MuseCode, "dca:fixture")
        };
        let app = app(p, Access::Hosted);
        let mut grant = initial(&app, parent).await;
        grant.begin_renewal(&app).unwrap();
        let mut steps = child(p, "new", 1800);
        match case {
            "other-owner" => {
                steps.truncate(1);
                steps[0].3["id"] = json!(9);
            }
            "other-endpoint" => steps[1].3["endpoints"]["api"] = json!("https://foreign.test"),
            "inactive" => steps[0].3["is_subs_active"] = json!(false),
            "payment" => steps[0].3["require_payment"] = json!(true),
            _ => steps[0].3["api_key"] = json!(parent),
        }
        let (http, peer) = auth_fixture::peer(steps).await;
        assert!(grant.renew(&app, &http).await.is_err(), "{case}");
        assert!(!peer.await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn expired_parent_never_reaches_the_issuer() {
    let app = app(Provider::MuseCode, Access::Desktop);
    let tokens = exchange::tokens(
        &app,
        br#"{"access_token":"dca:test","expires_at":12345678}"#,
        crate::unix_time_ms(),
        false,
    )
    .unwrap();
    let (http, peer) = auth_fixture::peer(vec![]).await;
    assert!(
        exchange::complete(&app, &http, "slot", tokens, None)
            .await
            .is_err()
    );
    assert!(peer.await.unwrap().is_empty());
}
