use super::*;
use crate::{WireApi, source_api_key_header_for};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

fn document() -> Value {
    json!({
        "type": "service_account",
        "client_email": "fixture@project-test.iam.gserviceaccount.com",
        "client_id": "123456",
        "private_key_id": "abcd",
        "project_id": "project-test",
        "token_uri": TOKEN,
        "private_key": "-----BEGIN PRIVATE KEY-----\ninvalid"
    })
}

#[test]
fn regional_garden_never_authorizes_another_project_or_a_model_link() {
    let base = root("project-test", "us-central1").unwrap();
    let row = |model: &str, region: &str| {
        json!({
            "name":format!("publishers/google/models/{model}"),
            "supportedActions":{"openGenerationAiStudio":{"references":{
                (region): {"uri":"https://untrusted.example.invalid/"}
            }}}
        })
    };
    let mut private = row("gemini-private", "us-central1");
    private["supportedActions"]["requestAccess"] = json!({});
    let page = json!({"publisherModels":[
        row("gemini-test", "us-central1"), row("gemini-elsewhere", "eu"),
        row("gemini-embedding-test", "us-central1"), private,
        row("gemini-../unsafe", "us-central1"), row("deploy-only", "us-central1")
    ]});
    assert_eq!(garden_models(&base, &page).unwrap(), ["gemini-test"]);
    let count = crate::gateway::hosted::hosted_token_count_url;
    assert_eq!(
        count(WireApi::Gemini, &base, "gemini-test")
            .unwrap()
            .as_str(),
        format!("{base}/models/gemini-test:countTokens")
    );
    assert!(count(WireApi::Gemini, &base, "../other").is_none());
    assert!(count(WireApi::Messages, &base, "gemini-test").is_none());
}

fn signed_document() -> Value {
    let mut data = document();
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rsa::{KeyPair, KeySize},
    };
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der: Pkcs8V1Der<'static> = key.as_der().unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    data["private_key"] =
        format!("-----BEGIN PRIVATE KEY-----\n{encoded}\n-----END PRIVATE KEY-----\n").into();
    data
}

#[test]
fn signed_exchange_has_no_delegation_or_document_supplied_audience() {
    let data = signed_document();
    let account = ServiceAccount::parse(&serde_json::to_vec(&data).unwrap()).unwrap();
    let assertion = account.assertion(1_000_000).unwrap();
    let payload = URL_SAFE_NO_PAD
        .decode(assertion.split('.').nth(1).unwrap())
        .unwrap();
    let claims: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(claims["aud"], TOKEN);
    assert_eq!(claims["iat"], 1000);
    assert_eq!(claims["exp"], 4600);
    assert_eq!(claims["scope"], SCOPE);
    assert!(claims.get("sub").is_none());
    for (field, value) in [
        ("token_uri", "https://untrusted.test/token"),
        ("type", "external_account"),
        ("universe_domain", "untrusted.test"),
        ("project_id", "../other"),
    ] {
        let mut forged = data.clone();
        forged[field] = value.into();
        assert!(ServiceAccount::parse(&serde_json::to_vec(&forged).unwrap()).is_err());
    }
}

#[tokio::test]
async fn tls_exchange_and_renewal_only_send_signed_assertions() {
    let host = "oauth2.googleapis.com";
    let response = |token| json!({"access_token":token,"token_type":"Bearer","expires_in":3600});
    let (http, requests) = crate::providers::auth_fixture::peer(vec![
        (host, "POST /token", 200, response("first-credential")),
        (host, "POST /token", 200, response("renewed-credential")),
        (
            host,
            "POST /token",
            403,
            json!({"error":"private-issuer-message"}),
        ),
    ])
    .await;
    let service = ServiceAccount::parse(&serde_json::to_vec(&signed_document()).unwrap()).unwrap();
    let grant = service
        .authorize_with_client("owner".into(), "global".into(), &http)
        .await
        .unwrap();
    let saved = grant.encode().unwrap();
    let restored =
        StoredGrant::read("owner", &grant.root().unwrap(), grant.expires, &saved).unwrap();
    let renewed = restored.renew_with_client(&http).await.unwrap();
    assert!(renewed.same_principal(&grant));
    assert_eq!(renewed.token("owner"), Some("renewed-credential"));
    let denied = renewed.renew_with_client(&http).await;
    assert_eq!(
        denied.err(),
        Some("Vertex service account authorization rejected")
    );
    for request in requests.await.unwrap() {
        let form = request.form();
        assert_eq!(form.len(), 2);
        assert_eq!(
            form["grant_type"],
            "urn:ietf:params:oauth:grant-type:jwt-bearer"
        );
        assert_eq!(form["assertion"].split('.').count(), 3);
        assert!(
            !request
                .headers
                .to_ascii_lowercase()
                .contains("authorization:")
        );
        assert!(!String::from_utf8_lossy(&request.body).contains("PRIVATE"));
    }
}

#[test]
fn service_grant_is_bound_to_issuer_project_region_source_and_expiry() {
    let reply = br#"{"access_token":"fixture-token","token_type":"Bearer","expires_in":3600}"#;
    let issue = |when| {
        ServiceAccount::parse(&serde_json::to_vec(&document()).unwrap())
            .unwrap()
            .issued("source".into(), "global".into(), reply, when)
            .unwrap()
    };
    let grant = issue(crate::unix_time_ms());
    let base = grant.root().unwrap();
    let raw = grant.encode().unwrap();
    let read = |source, base, expires| StoredGrant::read(source, base, expires, &raw);
    let restored = read("source", &base, grant.expires).unwrap();
    assert!(grant.same_principal(&restored));
    let mut sibling = issue(crate::unix_time_ms());
    sibling.source = "fresh".into();
    assert!(grant.claim().same_owner(&sibling.claim()));
    sibling.reuse_source(&restored).unwrap();
    assert!(sibling.same_principal(&restored));
    sibling.account.client_id = "123457".into();
    assert!(sibling.reuse_source(&restored).is_err());
    assert!(grant.capacity() == sibling.capacity());
    assert!(!grant.same_principal(&sibling));
    sibling.source = "second".into();
    sibling.account.private_key_id = "abcd01".into();
    assert!(grant.capacity() == sibling.capacity());
    assert!(!grant.same_principal(&sibling));
    sibling.account.client_email = "other@project-test.iam.gserviceaccount.com".into();
    assert!(grant.capacity() != sibling.capacity());
    sibling
        .account
        .client_email
        .clone_from(&grant.account.client_email);
    sibling.location = "us-east1".into();
    assert!(grant.capacity() != sibling.capacity());
    assert!(sibling.reuse_source(&restored).is_err());
    assert!(read("source", &base, grant.expires + 1).is_none());
    assert!(read("other", &base, grant.expires).is_none());
    assert!(read("source", &base.replace("global", "us-east1"), grant.expires).is_none());
    assert!(issue(1).token("source").is_none());
    assert!(grant.token("other").is_none());
    assert!(!is_root(
        &base.replace("googleapis.com", "googleapis.com.example.org")
    ));
    assert!(!is_root(&format!("{base}/../other")));
    let (name, value) =
        source_api_key_header_for(&base, WireApi::Gemini, restored.token("source").unwrap())
            .unwrap();
    assert_eq!(name, "authorization");
    assert!(value.is_sensitive());
    assert_eq!(value, "Bearer fixture-token");
}
