use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use sha2::{Digest, Sha256};

const HOST: &str = "auth.x.ai";
const DISCOVERY: &str = "GET /.well-known/openid-configuration";
const KEYS: &str = "GET /.well-known/jwks.json";

fn registration() -> Application {
    let mut config = app(Provider::GrokBuild, Access::Desktop);
    config.verify_account = None;
    config
}

fn metadata() -> Value {
    json!({
        "issuer":"https://auth.x.ai","token_endpoint":"https://auth.x.ai/oauth2/token",
        "device_authorization_endpoint":"https://auth.x.ai/oauth2/device/code",
        "userinfo_endpoint":"https://auth.x.ai/oauth2/userinfo",
        "jwks_uri":"https://auth.x.ai/.well-known/jwks.json",
        "subject_types_supported":["public"],"id_token_signing_alg_values_supported":["ES256"]
    })
}

fn claims() -> Value {
    let now = crate::unix_time_ms() / 1000;
    json!({
        "sub":"private-subject","iss":"https://auth.x.ai","aud":"fixture-app",
        "iat":now,"exp":now+600, "at_hash":B64.encode(&Sha256::digest(b"access")[..16])
    })
}

fn signed(payload: Value) -> (String, Value) {
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let bytes = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    let key = EcdsaKeyPair::from_pkcs8(alg, bytes.as_ref(), &rng).unwrap();
    let point = key.public_key().as_ref();
    let keys = json!({"keys":[{
        "kid":"test","alg":"ES256","kty":"EC","crv":"P-256","use":"sig",
        "x":B64.encode(&point[1..33]),"y":B64.encode(&point[33..])
    }]});
    let header = B64.encode(br#"{"alg":"ES256","kid":"test"}"#);
    let data = format!("{header}.{}", B64.encode(payload.to_string()));
    let sig = key.sign(&rng, data.as_bytes()).unwrap();
    (format!("{data}.{}", B64.encode(sig.as_ref())), keys)
}

fn issued(config: &Application, jwt: &str) -> exchange::Tokens {
    let body = json!({
        "access_token":"access","expires_in":300,"id_token":jwt,
        "refresh_token":"private-refresh","scope":config.scope()
    });
    exchange::tokens(
        config,
        body.to_string().as_bytes(),
        crate::unix_time_ms(),
        false,
    )
    .unwrap()
}

#[tokio::test]
async fn verified_discovery_fails_before_issuing_a_device_code_or_spending_a_refresh() {
    let config = registration();
    for (field, value) in [
        (
            "userinfo_endpoint",
            json!("https://auth.x.ai.invalid/userinfo"),
        ),
        ("userinfo_endpoint", json!("https://auth.x.ai/oauth2/token")),
        (
            "jwks_uri",
            json!("https://auth.x.ai/.well-known/jwks.json?a=b"),
        ),
        ("jwks_uri", Value::Null),
        ("subject_types_supported", json!(["pairwise"])),
        ("id_token_signing_alg_values_supported", json!(["HS256"])),
    ] {
        let mut meta = metadata();
        meta[field] = value;
        let (http, peer) = auth_fixture::peer(vec![(HOST, DISCOVERY, 200, meta); 2]).await;
        assert!(
            Login::start(config.clone(), Access::Desktop, "slot", &http)
                .await
                .is_err()
        );
        let mut old = StoredGrant::issue(
            &config,
            "slot",
            Some(&["subject"]),
            tokens(config.provider, "old"),
            None,
        )
        .unwrap();
        old.begin_renewal(&config).unwrap();
        assert_eq!(
            old.renew(&config, &http).await.err(),
            Some(RenewalError::NotSent)
        );
        for call in peer.await.unwrap() {
            assert!(call.body.is_empty() && !call.headers.contains("Bearer"));
        }
    }
    for response in [
        json!({"access_token":"access","expires_in":300,"sub":"ignored"}),
        json!({"access_token":"access","expires_in":300,"id_token":"jwt","scope":"api:access grok-cli:access"}),
    ] {
        assert!(exchange::tokens(&config, response.to_string().as_bytes(), 0, false).is_err());
    }
}

#[tokio::test]
async fn grok_signature_client_issuer_and_bearer_subject_must_agree() {
    let config = registration();
    for (field, value) in [
        ("iss", json!("https://wrong.invalid")),
        ("aud", json!("other-client")),
        ("aud", json!(["fixture-app", "other-client"])),
        ("azp", json!("other-client")),
        ("exp", json!(100)),
        ("iat", json!(crate::unix_time_ms() / 1000 + 600)),
        ("sub", json!("")),
        ("at_hash", json!("not-this-access-token")),
        ("wrong-signature", Value::Null),
        ("ambiguous-key", Value::Null),
    ] {
        let mut payload = claims();
        payload[field] = value;
        let (jwt, mut keys) = signed(payload);
        if field == "wrong-signature" {
            keys = signed(claims()).1;
        } else if field == "ambiguous-key" {
            let duplicate = keys["keys"][0].clone();
            keys["keys"].as_array_mut().unwrap().push(duplicate);
        }
        let (http, peer) = auth_fixture::peer(vec![(HOST, KEYS, 200, keys)]).await;
        let result = exchange::complete(&config, &http, "slot", issued(&config, &jwt), None).await;
        assert_eq!(result.err(), Some(INVALID), "{field}");
        assert!(!peer.await.unwrap()[0].headers.contains("Bearer"));
    }
    for profile in [
        json!({"sub":"another"}),
        json!({"sub":"private-subject","iss":"https://elsewhere.invalid"}),
        json!({"email":"private@example.test"}),
    ] {
        let (jwt, keys) = signed(claims());
        let (http, peer) = auth_fixture::peer(vec![
            (HOST, KEYS, 200, keys),
            (HOST, "GET /oauth2/userinfo", 200, profile),
        ])
        .await;
        let result = exchange::complete(&config, &http, "slot", issued(&config, &jwt), None).await;
        assert_eq!(result.err(), Some(INVALID));
        assert_eq!(peer.await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn grok_login_and_refresh_prove_the_same_public_subject() {
    let config = registration();
    let (jwt, keys) = signed(claims());
    let (http, peer) = auth_fixture::peer(vec![
        (HOST, DISCOVERY, 200, metadata()),
        (
            HOST,
            "POST /oauth2/device/code",
            200,
            json!({
                "verification_uri":"https://auth.x.ai/verify","user_code":"CODE",
                "device_code":"private-device","expires_in":300,"interval":5
            }),
        ),
        (
            HOST,
            "POST /oauth2/token",
            200,
            json!({
                "id_token":jwt,"access_token":"access","expires_in":300,"refresh_token":"renew"
            }),
        ),
        (HOST, KEYS, 200, keys),
        (
            HOST,
            "GET /oauth2/userinfo",
            200,
            json!({"sub":"private-subject","name":"ignored"}),
        ),
    ])
    .await;
    let (mut login, challenge) = Login::start(config.clone(), Access::Desktop, "slot", &http)
        .await
        .unwrap();
    let Challenge::Device { challenge } = challenge else {
        panic!()
    };
    tokio::time::sleep(std::time::Duration::from_secs(challenge.poll_after_seconds)).await;
    let result = login
        .advance(&challenge.attempt_id, &config, None, &http)
        .await
        .unwrap();
    let Progress::Authorized(grant) = result else {
        panic!()
    };
    let calls = peer.await.unwrap();
    assert!(calls[4].headers.contains("Bearer access"));
    assert!(!calls[3].headers.contains("Bearer"));
    let raw = grant.encode().unwrap();
    assert!(!raw.contains("private-subject") && !raw.contains(&jwt) && !raw.contains("ignored"));
    assert_eq!(json!(grant.info())["canReauthorize"], true);
    for sub in ["private-subject", "other-subject"] {
        let mut old =
            StoredGrant::read(config.provider, "slot", grant.expires_at_ms(), &raw).unwrap();
        old.begin_renewal(&config).unwrap();
        let (http, peer) = auth_fixture::peer(vec![
            (HOST, DISCOVERY, 200, metadata()),
            (
                HOST,
                "POST /oauth2/token",
                200,
                json!({"access_token":"next","expires_in":3600}),
            ),
            (HOST, "GET /oauth2/userinfo", 200, json!({"sub":sub})),
        ])
        .await;
        let result = old.renew(&config, &http).await;
        assert!(peer.await.unwrap()[2].headers.contains("Bearer next"));
        if sub == "private-subject" {
            assert!(result.unwrap().same_principal(&grant));
        } else {
            assert_eq!(result.err(), Some(RenewalError::Unconfirmed));
        }
    }
}
