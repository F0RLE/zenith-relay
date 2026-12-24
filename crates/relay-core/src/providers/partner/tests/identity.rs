use super::*;

fn verified(provider: Provider) -> Application {
    let mut config = app(provider, Access::Desktop);
    config.verify_account = Some(true);
    config
}

#[test]
fn account_lookup_requires_an_enabled_inference_adapter() {
    assert!(
        serde_json::from_value::<Application>(json!({"provider":"kimi_ai","verify_account":null}))
            .is_err()
    );
    for provider in Provider::ALL {
        for host in [Access::Desktop, Access::Hosted] {
            let mut config = verified(provider);
            config.access = host;
            let mut automatic = config.clone();
            automatic.verify_account = None;
            assert_eq!(
                json!(automatic.connector_info(host).unwrap())["grant_policy"]["capacity_scope"],
                if provider == Provider::MuseCode {
                    "issuer"
                } else {
                    "principal"
                }
            );
            automatic.access = Access::SignIn;
            assert!(!automatic.account_lookup());
            let info = config.connector_info(host);
            if matches!(
                provider,
                Provider::KimiAi | Provider::KimiCom | Provider::GrokBuild
            ) {
                assert_eq!(
                    json!(info.unwrap())["grant_policy"]["capacity_scope"],
                    "principal"
                );
                assert!(
                    StoredGrant::issue(&config, "a", None, tokens(provider, "first"), None)
                        .is_err()
                );
            } else {
                assert!(info.is_none());
            }
            config.access = Access::SignIn;
            assert!(config.validate(host).is_err());
        }
    }
}

async fn kimi(config: &Application, source: &str, token: &str, subject: &str) -> StoredGrant {
    let provider = config.provider;
    let mut issued = tokens(provider, token);
    issued.device = kimi::Device::for_login(provider);
    let device = issued.device.as_ref().unwrap().id().to_owned();
    let host = if provider == Provider::KimiAi {
        "api.kimi.ai"
    } else {
        "api.kimi.com"
    };
    let (http, peer) = auth_fixture::peer(vec![(
        host,
        "GET /coding/v1/me",
        200,
        json!({"user_id":subject,"email":"private@example.test","global_id":"ignored"}),
    )])
    .await;
    let grant = exchange::complete(config, &http, source, issued, None)
        .await
        .unwrap()
        .unwrap();
    let requests = peer.await.unwrap();
    let headers = &requests[0].headers;
    assert!(headers.contains(&format!("authorization: Bearer {token}")));
    assert!(headers.contains(&format!("x-msh-device-id: {device}")));
    assert!(requests[0].body.is_empty());
    let sealed = grant.encode().unwrap();
    for private in [subject, "private@example.test", "ignored"] {
        assert!(!sealed.contains(private));
        assert!(!json!(grant.info()).to_string().contains(private));
    }
    assert_eq!(json!(grant.info())["canReauthorize"], true);
    StoredGrant::read(provider, source, grant.expires_at_ms(), &sealed).unwrap()
}

#[tokio::test]
async fn regional_capacity_is_not_a_device_token_client_or_source_binding() {
    let mut ai = verified(Provider::KimiAi);
    ai.verify_account = None;
    let com = verified(Provider::KimiCom);
    let first = kimi(&ai, "one", "token-a", "workspace-user-a").await;
    let same = kimi(&ai, "one", "token-b", "workspace-user-a").await;
    let mut duplicate = kimi(&ai, "two", "token-c", "workspace-user-a").await;
    let other = kimi(&ai, "one", "token-d", "workspace-user-b").await;
    let region = kimi(&com, "two", "token-e", "workspace-user-a").await;
    let mut changed = ai.clone();
    changed.client_id = "other-app".into();
    let client = kimi(&changed, "one", "token-f", "workspace-user-a").await;
    assert!(first.same_principal(&same));
    for grant in [&duplicate, &client] {
        assert!(grant.conflicts_with(&first));
        assert!(!grant.same_principal(&first));
    }
    for grant in [&other, &region] {
        assert!(!grant.conflicts_with(&first));
        assert!(!grant.same_principal(&first));
    }
    for wrong in [&other, &region, &client] {
        assert!(duplicate.reuse_desktop_source(wrong).is_err());
    }
    assert!(duplicate.token("two", &ai).is_some());
    duplicate.reuse_desktop_source(&first).unwrap();
    assert!(duplicate.same_principal(&first));
    assert!(duplicate.token("two", &ai).is_none());
    let plan = crate::providers::keys::SubscriptionKey::KimiCode;
    let wire = WireApi::ChatCompletions;
    let endpoint = ai.provider.hosted_endpoint_for(wire).unwrap();
    assert!(first.exclusive_issuer() == plan.capacity(&endpoint, wire));
    assert!(region.exclusive_issuer() != first.exclusive_issuer());
    let old = app(ai.provider, Access::Desktop);
    let mut legacy =
        StoredGrant::issue(&old, "old", None, tokens(ai.provider, "legacy"), None).unwrap();
    assert!(legacy.conflicts_with(&first) && first.conflicts_with(&legacy));
    assert!(Some(legacy.capacity()) == first.exclusive_issuer());
    assert!(first.token("one", &old).is_none());
    for (grant, source) in [(&first, "one"), (&legacy, "old")] {
        let mut slot: Value = serde_json::from_str(&grant.encode().unwrap()).unwrap();
        slot["identified"] = json!(!slot["identified"].as_bool().unwrap());
        let raw = slot.to_string();
        assert!(StoredGrant::read(ai.provider, source, grant.expires_at_ms(), &raw).is_none());
    }
    legacy.begin_renewal(&ai).unwrap();
    let (http, peer) = auth_fixture::peer(vec![(
        "auth.kimi.ai",
        "POST /api/oauth/token",
        200,
        json!({"access_token":"rotated","expires_in":3600}),
    )])
    .await;
    let legacy = legacy.renew(&ai, &http).await.unwrap();
    assert_eq!(peer.await.unwrap().len(), 1);
    assert_eq!(json!(legacy.info())["canReauthorize"], false);
    assert!(legacy.conflicts_with(&other));
}

#[tokio::test]
async fn missing_or_mismatched_kimi_identity_never_downgrades_a_slot() {
    let config = verified(Provider::KimiCom);
    for (status, profile) in [
        (500, json!({"user_id":"subject"})),
        (
            200,
            json!({"email":"private@example.test","global_id":"ignored"}),
        ),
        (200, json!({"user_id":42})),
        (200, json!({"user_id":" subject"})),
        (200, json!({"user_id":""})),
        (200, json!({"user_id":"a".repeat(256)})),
        (200, json!({"user_id":"subject","error":"failed"})),
    ] {
        let (http, peer) =
            auth_fixture::peer(vec![("api.kimi.com", "GET /coding/v1/me", status, profile)]).await;
        let mut issued = tokens(config.provider, "access");
        issued.device = kimi::Device::for_login(config.provider);
        assert!(
            exchange::complete(&config, &http, "slot", issued, None)
                .await
                .is_err()
        );
        assert_eq!(peer.await.unwrap().len(), 1);
    }
    let mut old = kimi(&config, "slot", "access", "workspace-user").await;
    let marker = old.begin_renewal(&config).unwrap();
    let fenced = StoredGrant::read(config.provider, "slot", old.expires_at_ms(), &marker).unwrap();
    let (http, peer) = auth_fixture::peer(vec![
        (
            "auth.kimi.com",
            "POST /api/oauth/token",
            200,
            json!({"access_token":"new-token","expires_in":3600,"refresh_token":"rotated"}),
        ),
        (
            "api.kimi.com",
            "GET /coding/v1/me",
            200,
            json!({"user_id":"other-user"}),
        ),
    ])
    .await;
    assert_eq!(
        old.renew(&config, &http).await.err(),
        Some(RenewalError::Unconfirmed)
    );
    assert!(!fenced.can_renew() && fenced.token("slot", &config).is_none());
    assert!(peer.await.unwrap()[1].headers.contains("Bearer new-token"));
}

#[tokio::test]
async fn antigravity_reopens_project_and_separate_tiers_without_public_profile_data() {
    let provider = Provider::Antigravity;
    for host in [Access::Desktop, Access::Hosted] {
        let config = app(provider, host);
        let token = json!({
            "access_token":"fixture-access", "refresh_token":"fixture-renew",
            "expires_in":3600, "scope":config.scope()
        });
        let mut issued = exchange::tokens(
            &config,
            token.to_string().as_bytes(),
            crate::unix_time_ms(),
            false,
        )
        .unwrap();
        issued.verified_google = Some(Box::new(google::Identity {
            sub: "fixture-subject".into(),
            ..Default::default()
        }));
        let (http, peer) = auth_fixture::peer(vec![(
            "cloudcode-pa.googleapis.com",
            "POST /v1internal:loadCodeAssist",
            200,
            json!({"cloudaicompanionProject":"projects/fixture-project",
                "currentTier":{"id":"fixture-current"},"paidTier":{"id":"fixture-paid"},
                "regionCode":"fixture-region"}),
        )])
        .await;
        let grant = exchange::complete(&config, &http, "slot", issued, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peer.await.unwrap().len(), 1);
        let saved = StoredGrant::read(
            provider,
            "slot",
            grant.expires_at_ms(),
            &grant.encode().unwrap(),
        )
        .unwrap();
        assert!(saved.same_principal(&grant));
        let raw: Value = serde_json::from_str(&saved.encode().unwrap()).unwrap();
        assert_eq!(raw["profile"]["workspace"], "fixture-project");
        assert_eq!(raw["profile"]["current_tier"], "fixture-current");
        assert_eq!(raw["profile"]["paid_tier"], "fixture-paid");
        assert_eq!(raw["profile"]["region"], "fixture-region");
        assert!(!json!(saved.info()).to_string().contains("fixture-"));
    }
}

#[tokio::test]
async fn muse_mint_metadata_is_not_a_verified_principal() {
    let p = Provider::MuseCode;
    let config = app(p, Access::Desktop);
    let issue = async |name: &str| {
        let (http, peer) = auth_fixture::peer(vec![(
            "api.meta.ai",
            "POST /muse-code/key",
            200,
            json!({"api_key":format!("key-{name}"),"base_url":"https://api.meta.ai/v1",
                "require_payment":false,"is_subs_active":true,"user_id":name,
                "user_email":format!("{name}@example.test"),"subs_tier_id":name}),
        )])
        .await;
        let grant = exchange::complete(&config, &http, name, tokens(p, "dca:login"), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peer.await.unwrap().len(), 1);
        assert_eq!(json!(grant.info())["canReauthorize"], false);
        assert!(!grant.encode().unwrap().contains("@example.test"));
        grant
    };
    let first = issue("one").await;
    let second = issue("two").await;
    assert!(first.conflicts_with(&second) && !first.same_principal(&second));
}
