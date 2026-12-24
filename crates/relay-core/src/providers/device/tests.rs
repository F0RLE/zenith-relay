use super::*;
use serde_json::json;

fn start() -> (Attempt, Challenge) {
    let data = json!({
        "verification_uri":"https://huggingface.co/oauth/device",
        "user_code":"USER-CODE",
        "device_code":"synthetic-private-code",
        "expires_in":600,
        "interval":3
    });
    Attempt::from_response("public".into(), Instant::now(), data.to_string().as_bytes()).unwrap()
}

fn claim(attempt: &mut Attempt, id: &str) -> Poll {
    attempt.next = Instant::now();
    let Step::Send(poll) = attempt.claim(id).unwrap() else {
        panic!("expected poll")
    };
    assert!(matches!(attempt.claim(id), Ok(Step::Wait(_))));
    poll
}

#[tokio::test]
async fn tls_device_exchange_proves_subject_and_never_sends_bearer_to_the_proxy() {
    let host = "huggingface.co";
    let (http, requests) = crate::providers::auth_fixture::peer(vec![
        (
            host,
            "POST /oauth/device",
            200,
            json!({
                "verification_uri":DEVICE, "user_code":"TEST-ONLY",
                "device_code":"synthetic-private", "expires_in":600
            }),
        ),
        (
            host,
            "POST /oauth/token",
            400,
            json!({"error":"authorization_pending"}),
        ),
        (
            host,
            "POST /oauth/token",
            200,
            json!({
                "access_token":"hf_oauth_synthetic", "token_type":"bearer",
                "expires_in":3600, "scope":"inference-api openid"
            }),
        ),
        (
            host,
            "GET /oauth/userinfo",
            200,
            json!({
                "sub":"test-user","email":"ignored","preferred_username":"private","isPro":true
            }),
        ),
    ])
    .await;
    let (mut attempt, prompt) = Attempt::begin_with_client("fixture".into(), &http, false)
        .await
        .unwrap();
    let id = &prompt.attempt_id;
    let pending = claim(&mut attempt, id).exchange_with_client(&http).await;
    assert!(attempt.accept(pending).unwrap().is_err());
    let ready = claim(&mut attempt, id).exchange_with_client(&http).await;
    let grant = attempt.accept(ready).unwrap().unwrap();
    assert!(attempt.can_commit(id, &grant));
    let identity = grant.identity_with_client(&http).await.unwrap();
    assert_eq!(identity.subject.as_str(), "test-user");
    assert!(identity.profile.is_none());
    let requests = requests.await.unwrap();
    assert_eq!(requests[0].form()["scope"], SCOPE);
    for request in &requests[1..3] {
        let form = request.form();
        assert_eq!(form["client_id"], "fixture");
        assert_eq!(form["device_code"], "synthetic-private");
        assert_eq!(
            form["grant_type"],
            "urn:ietf:params:oauth:grant-type:device_code"
        );
        assert!(!form.contains_key("client_secret"));
    }
    assert!(requests[3].headers.contains("Bearer hf_oauth_synthetic"));
    assert!(requests[3].body.is_empty());
}

#[tokio::test]
async fn requested_profile_is_sealed_without_changing_ownership_or_requesting_email() {
    let host = "huggingface.co";
    let (http, requests) = crate::providers::auth_fixture::peer(vec![
        (
            host,
            "POST /oauth/device",
            200,
            json!({
                "verification_uri":DEVICE, "user_code":"TEST-ONLY",
                "device_code":"synthetic-private", "expires_in":600
            }),
        ),
        (
            host,
            "POST /oauth/token",
            200,
            json!({
                "access_token":"hf_oauth_synthetic", "token_type":"bearer",
                "expires_in":3600, "scope":"profile inference-api openid"
            }),
        ),
        (
            host,
            "GET /oauth/userinfo",
            200,
            json!({
                "sub":"test-user","preferred_username":"demo-user","isPro":false,
                "email":"private@example.invalid","groups":["private-organization"],"canPay":true
            }),
        ),
    ])
    .await;
    let (mut attempt, prompt) = Attempt::begin_with_client("fixture".into(), &http, true)
        .await
        .unwrap();
    let poll = claim(&mut attempt, &prompt.attempt_id)
        .exchange_with_client(&http)
        .await;
    let grant = attempt.accept(poll).unwrap().unwrap();
    let identity = grant.identity_with_client(&http).await.unwrap();
    let raw = identity.encode("source", "fixture").unwrap();
    let restored = StoredGrant::read("source", grant.expires_at_ms, &raw).unwrap();
    let profile = serde_json::to_value(restored.profile()).unwrap();
    assert_eq!(profile["username"], "demo-user");
    assert_eq!(profile["isPro"], false);
    assert!(profile["observedAtMs"].as_u64().unwrap() > 0);
    assert_eq!(profile.as_object().unwrap().len(), 3);
    assert!(!raw.contains("private") && !raw.contains("test-user"));
    let first =
        StoredGrant::encode("source", "fixture", "test-user", grant.expires_at_ms, "old").unwrap();
    let old = StoredGrant::read("source", grant.expires_at_ms, &first).unwrap();
    assert!(restored.same_principal(&old) && restored.capacity() == old.capacity());
    let invalid = grant
        .identity_from(br#"{"sub":"one","preferred_username":"hf_oauth_synthetic","isPro":"true"}"#)
        .unwrap();
    assert!(invalid.profile.is_none());
    assert_eq!(requests.await.unwrap()[0].form()["scope"], PROFILE_SCOPE);
}

#[test]
fn device_secrets_stay_private_and_slow_down_changes_later_intervals() {
    let (mut attempt, challenge) = start();
    let public = serde_json::to_string(&challenge).unwrap();
    assert!(!public.contains("synthetic-private-code"));
    let id = &challenge.attempt_id;
    assert!(matches!(attempt.claim(id), Ok(Step::Wait(_))));
    assert!(attempt.claim("foreign").is_err());
    for (error, wait) in [
        ("authorization_pending", 3),
        ("slow_down", 8),
        ("authorization_pending", 8),
        ("slow_down", 13),
    ] {
        let poll = claim(&mut attempt, id);
        let body = json!({"error":error}).to_string();
        let reply = Reply {
            id: poll.id,
            outcome: Poll::decode(400, body.as_bytes(), 1, false),
        };
        assert_eq!(attempt.accept(reply).unwrap().err(), Some(wait));
    }
    let poll = claim(&mut attempt, id);
    let reply = Reply {
        id: poll.id,
        outcome: Poll::decode(400, br#"{"error":"access_denied"}"#, 1, false),
    };
    assert!(attempt.accept(reply).is_err());
    assert!(attempt.claim(id).is_err());
}

#[test]
fn device_success_is_bound_to_a_single_live_attempt() {
    let (mut attempt, challenge) = start();
    let id = &challenge.attempt_id;
    let poll = claim(&mut attempt, id);
    let started = timestamp().unwrap();
    let reply = Reply {
        id: poll.id,
        outcome: Poll::decode(
            200,
            br#"{"access_token":"fixture","token_type":"bearer","expires_in":60,"scope":"inference-api openid"}"#,
            started,
            false,
        ),
    };
    let grant = attempt.accept(reply).unwrap().unwrap();
    assert_eq!(grant.expires_at_ms, started + 30_000);
    assert!(attempt.can_commit(id, &grant));
    assert!(attempt.claim(id).is_err());
    assert!(!start().0.can_commit(id, &grant));
    attempt.expires = Instant::now();
    assert!(!attempt.can_commit(id, &grant));
}

#[test]
fn connection_timeouts_back_off_without_redemption_or_overrunning_expiry() {
    let (mut attempt, challenge) = start();
    let id = &challenge.attempt_id;
    for expected in [6, 12, 24, 48, 96, 192, 384] {
        let poll = claim(&mut attempt, id);
        let reply = Reply {
            id: poll.id,
            outcome: Ok(Outcome::ConnectionTimeout),
        };
        assert_eq!(attempt.accept(reply).unwrap().err(), Some(expected));
        assert!(matches!(attempt.claim(id), Ok(Step::Wait(_))));
    }
    let poll = claim(&mut attempt, id);
    let reply = Reply {
        id: poll.id,
        outcome: Ok(Outcome::ConnectionTimeout),
    };
    assert!(attempt.accept(reply).is_err());
    assert!(attempt.claim(id).is_err());
}

#[test]
fn expired_identity_can_be_renewed_but_cannot_supply_a_token() {
    let expiry = timestamp().unwrap() + 60_000;
    let raw = StoredGrant::encode("one", "app", "owner", expiry, "fixture").unwrap();
    let active = StoredGrant::read("one", expiry, &raw).unwrap();
    assert_eq!(active.token("one"), Some("fixture"));
    assert!(active.token("two").is_none());
    assert!(StoredGrant::read("two", expiry, &raw).is_none());
    assert!(StoredGrant::read("one", expiry + 1, &raw).is_none());
    let mut old = serde_json::from_str::<serde_json::Value>(&raw).unwrap();
    old["expires"] = 1.into();
    old.as_object_mut().unwrap().remove("capacity");
    let prior = StoredGrant::read("one", 1, &old.to_string()).unwrap();
    assert!(prior.capacity().is_none());
    assert!(active.same_principal(&prior));
    for (client, subject, same) in [
        ("app", "owner", true),
        ("app", "other", false),
        ("another", "owner", false),
    ] {
        let slot = StoredGrant::encode("two", client, subject, expiry, "different").unwrap();
        let other = StoredGrant::read("two", expiry, &slot).unwrap();
        assert_eq!(active.capacity() == other.capacity(), same);
        assert!(!other.same_principal(&active));
    }
    assert!(prior.token("one").is_none());
    assert!(StoredGrant::encode("one", "app", "owner", 1, "fixture").is_none());
}

#[test]
fn untrusted_verification_link_scope_errors_and_late_success_are_terminal() {
    let echoed = br#"{"verification_uri":"https://huggingface.co/device","user_code":"same","device_code":"same","expires_in":600}"#;
    assert!(Attempt::from_response("fixture".into(), Instant::now(), echoed).is_err());
    let data = br#"{"verification_uri":"https://huggingface.co.example/device","user_code":"test","device_code":"secret","expires_in":600}"#;
    assert!(Attempt::from_response("app".into(), Instant::now(), data).is_err());
    let body = br#"{"access_token":"fixture","token_type":"bearer","expires_in":3600,"scope":"read-repos"}"#;
    assert!(Poll::decode(200, body, 0, false).is_err());
    let extra = br#"{"access_token":"fixture","token_type":"bearer","expires_in":60,"scope":"profile openid inference-api"}"#;
    assert!(Poll::decode(200, extra, 0, false).is_err());
    let reduced = br#"{"access_token":"fixture","token_type":"bearer","expires_in":60,"scope":"openid inference-api"}"#;
    let Outcome::Authorized(grant) =
        Poll::decode(200, reduced, timestamp().unwrap(), true).unwrap()
    else {
        panic!("missing grant")
    };
    assert!(!grant.read_profile);
    assert!(
        grant
            .identity_from(br#"{"preferred_username":"demo"}"#)
            .is_err()
    );
    assert!(grant.identity_from(br#"{"sub":""}"#).is_err());
    assert!(
        grant
            .identity_from(br#"{"sub":"one","sub":"two"}"#)
            .is_err()
    );
    assert_eq!(
        grant
            .identity_from(br#"{"sub":"fixture"}"#)
            .unwrap()
            .subject
            .as_str(),
        "fixture"
    );
    assert!(Poll::decode(200, br#"{"error":"authorization_pending"}"#, 0, false).is_err());
    assert!(Poll::decode(400, br#"{"error":"expired_token"}"#, 0, false).is_err());
    let (mut attempt, challenge) = start();
    let poll = claim(&mut attempt, &challenge.attempt_id);
    attempt.expires = Instant::now();
    let reply = Reply {
        id: poll.id,
        outcome: Poll::decode(
            200,
            br#"{"access_token":"fixture","token_type":"bearer","expires_in":60}"#,
            timestamp().unwrap(),
            false,
        ),
    };
    assert!(attempt.accept(reply).is_err());
}
