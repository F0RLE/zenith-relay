//! PKCE and device-bound refresh for the Google per-user quota grant.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::json;
use sha2::{Digest, Sha256};

const TOKEN: &str = "https://oauth2.googleapis.com/token";

pub(super) fn key() -> Result<Zeroizing<String>> {
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .map_err(|_| INVALID)?;
    Ok(Zeroizing::new(B64.encode(key.as_ref())))
}

fn proof(private: &str, jti: &str, nonce: Option<&str>) -> Result<String> {
    let bytes = Zeroizing::new(B64.decode(private).map_err(|_| INVALID)?);
    let rng = SystemRandom::new();
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &bytes, &rng)
        .map_err(|_| INVALID)?;
    let point = key.public_key().as_ref();
    let header = json!({"typ":"dpop+jwt","alg":"ES256","jwk":{
        "kty":"EC","crv":"P-256","x":B64.encode(&point[1..33]),"y":B64.encode(&point[33..]),
    }});
    let mut payload = json!({"htm":"POST","htu":TOKEN,"iat":crate::unix_time_ms()/1000,"jti":jti});
    if let Some(nonce) = nonce {
        payload["nonce"] = json!(nonce);
    }
    let data = format!(
        "{}.{}",
        B64.encode(header.to_string()),
        B64.encode(payload.to_string())
    );
    let signature = key.sign(&rng, data.as_bytes()).map_err(|_| INVALID)?;
    Ok(format!("{data}.{}", B64.encode(signature.as_ref())))
}

#[derive(Default, Deserialize)]
pub(super) struct Identity {
    pub sub: String,
    #[serde(default)]
    pub name: serde_json::Value,
    #[serde(default)]
    pub email: serde_json::Value,
    #[serde(default)]
    pub email_verified: serde_json::Value,
}

#[derive(Deserialize)]
struct Claims {
    #[serde(flatten)]
    identity: Identity,
    nonce: Option<String>,
    azp: Option<String>,
    iat: u64,
}

async fn subject(
    http: &reqwest::Client,
    token: &str,
    client: &str,
    nonce: Option<&str>,
) -> Result<Identity> {
    let header = decode_header(token).map_err(|_| INVALID)?;
    let kid = header.kid.filter(|s| valid(s, 256)).ok_or(INVALID)?;
    if header.alg != Algorithm::RS256 {
        return Err(INVALID);
    }
    let bytes =
        exchange::send(http, http.get("https://www.googleapis.com/oauth2/v3/certs")).await?;
    let keys: JwkSet = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    let key = DecodingKey::from_jwk(keys.find(&kid).ok_or(INVALID)?).map_err(|_| INVALID)?;
    let mut policy = Validation::new(Algorithm::RS256);
    policy.set_issuer(&["https://accounts.google.com", "accounts.google.com"]);
    policy.set_audience(&[client]);
    policy.set_required_spec_claims(&["iss", "aud", "exp", "sub"]);
    policy.leeway = 0;
    let claims = decode::<Claims>(token, &key, &policy)
        .map_err(|_| INVALID)?
        .claims;
    if nonce.is_some() && claims.nonce.as_deref() != nonce
        || claims.azp.as_deref().is_some_and(|party| party != client)
        || claims.iat > crate::unix_time_ms() / 1000 + 60
        || !valid(&claims.identity.sub, 255)
    {
        return Err(INVALID);
    }
    Ok(claims.identity)
}

pub(super) async fn exchange(
    app: &Application,
    http: &reqwest::Client,
    fields: &[(&str, &str)],
    private: Option<&str>,
    oidc_nonce: Option<&str>,
) -> std::result::Result<exchange::Tokens, RenewalError> {
    let secret = app.secret().map_err(|_| RenewalError::NotSent)?;
    exchange_pinned(
        app,
        http,
        fields,
        private,
        oidc_nonce,
        secret.as_deref().map(String::as_str),
    )
    .await
}

async fn exchange_pinned(
    app: &Application,
    http: &reqwest::Client,
    fields: &[(&str, &str)],
    private: Option<&str>,
    oidc_nonce: Option<&str>,
    secret: Option<&str>,
) -> std::result::Result<exchange::Tokens, RenewalError> {
    if (app.provider == Provider::GoogleUltra) != private.is_some() {
        return Err(RenewalError::Rejected);
    }
    let mut form = fields.to_vec();
    form.push(("client_id", &app.client_id));
    if let Some(secret) = secret {
        form.push(("client_secret", secret));
    }
    let started = crate::unix_time_ms();
    let mut nonce = None;
    for _ in 0..2 {
        let mut request = http.post(TOKEN).form(&form);
        if let Some(private) = private {
            let jti = fields
                .iter()
                .find(|(k, _)| *k == "code")
                .map(|(_, code)| B64.encode(Sha256::digest(code.as_bytes())))
                .unwrap_or_else(super::super::attempts::nonce);
            let signature =
                proof(private, &jti, nonce.as_deref()).map_err(|_| RenewalError::Rejected)?;
            let mut header = reqwest::header::HeaderValue::from_str(&signature)
                .map_err(|_| RenewalError::Rejected)?;
            header.set_sensitive(true);
            request = request.header("dpop", header);
        }
        let (status, challenge, body) = exchange::response(http, request).await?;
        if status == 400
            && private.is_some()
            && nonce.is_none()
            && challenge.is_some()
            && serde_json::from_slice::<serde_json::Value>(&body)
                .is_ok_and(|v| v["error"] == "use_dpop_nonce")
        {
            nonce = challenge;
            continue;
        }
        exchange::token_status(status, &body)?;
        let mut tokens = exchange::tokens(app, &body, started, oidc_nonce.is_none())
            .map_err(|_| RenewalError::Unconfirmed)?;
        // No error after this point can release the previous refresh token,
        // including a refused connection to the certificates or profile host.
        let identity = if let Some(token) = tokens.id_token.take() {
            subject(http, &token, &app.client_id, oidc_nonce)
                .await
                .map_err(|_| RenewalError::Unconfirmed)?
        } else if oidc_nonce.is_none() {
            // A refresh may omit the signed ID token. Userinfo proves the
            // subject for the binding check, not signed profile attributes.
            #[derive(Deserialize)]
            struct Subject {
                sub: String,
            }
            let body = exchange::send(
                http,
                http.get("https://www.googleapis.com/oauth2/v3/userinfo")
                    .bearer_auth(tokens.access.as_str()),
            )
            .await
            .map_err(|_| RenewalError::Unconfirmed)?;
            let subject =
                serde_json::from_slice::<Subject>(&body).map_err(|_| RenewalError::Unconfirmed)?;
            Identity {
                sub: subject.sub,
                ..Identity::default()
            }
        } else {
            return Err(RenewalError::Unconfirmed);
        };
        tokens.verified_google = Some(Box::new(identity));
        return Ok(tokens);
    }
    Err(RenewalError::Unconfirmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::auth_fixture::{self, oidc};

    #[tokio::test]
    async fn refresh_without_a_signed_id_token_uses_only_the_subject() {
        let app = Application {
            provider: Provider::GoogleUltra,
            client_id: "synthetic-app".into(),
            access: Access::Hosted,
            redirect_uri: Some("http://127.0.0.1:12345/callback".into()),
            extra_usage_disabled: true,
            verify_account: None,
            login_mode: LoginMode::Standard,
        };
        let private = super::key().unwrap();
        let (http, peer) = auth_fixture::peer(vec![
            (
                "oauth2.googleapis.com",
                "POST /token",
                200,
                json!({
                    "access_token":"rotated","expires_in":3600,"scope":app.scope()
                }),
            ),
            (
                "www.googleapis.com",
                "GET /oauth2/v3/userinfo",
                200,
                json!({
                    "sub":"fixture-user", "name":"unsigned name",
                    "email":"unsigned@example.test", "email_verified":true
                }),
            ),
        ])
        .await;
        let tokens = exchange_pinned(
            &app,
            &http,
            &[("refresh_token", "fixture")],
            Some(&private),
            None,
            None,
        )
        .await
        .unwrap();
        let grant = exchange::complete(&app, &http, "fixture", tokens, Some(private))
            .await
            .unwrap()
            .unwrap();
        let sealed = grant.encode().unwrap();
        assert!(sealed.contains("fixture-user"));
        assert!(!sealed.contains("unsigned"));
        assert_eq!(peer.await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn ultra_subject_only_refresh_preserves_the_last_signed_profile_not_its_freshness() {
        for access in [Access::Hosted, Access::Desktop] {
            check_ultra_refresh(access).await;
        }
    }

    async fn check_ultra_refresh(access: Access) {
        let app = Application {
            provider: Provider::GoogleUltra,
            client_id: "synthetic-app".into(),
            access,
            redirect_uri: Some("http://127.0.0.1:12345/callback".into()),
            extra_usage_disabled: true,
            verify_account: None,
            login_mode: LoginMode::Standard,
        };
        let now = crate::unix_time_ms() / 1000;
        let sign = |fields: serde_json::Value| {
            let mut claims = json!({
                "iss":"https://accounts.google.com","aud":app.client_id,"iat":now,
                "exp":now+300,"nonce":"fixture-nonce","sub":"fixture-user"
            });
            claims
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            oidc::sign(&claims)
        };
        let private = key().unwrap();
        let (http, login) = auth_fixture::peer(vec![
            ("oauth2.googleapis.com", "POST /token", 200, json!({
                "access_token":"initial","refresh_token":"renew","expires_in":120,"scope":app.scope(),
                "id_token":sign(json!({"name":"Signed name","email":"signed@example.test","email_verified":true}))
            })),
            ("www.googleapis.com", "GET /oauth2/v3/certs", 200, oidc::keys()),
        ]).await;
        let tokens = exchange_pinned(
            &app,
            &http,
            &[("code", "fixture")],
            Some(&private),
            Some("fixture-nonce"),
            None,
        )
        .await
        .unwrap();
        let saved = exchange::complete(&app, &http, "fixture", tokens, Some(private.clone()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(login.await.unwrap().len(), 2);
        let sealed = saved.encode().unwrap();
        let revision = saved.authorization_revision();
        assert_eq!(revision.is_some(), access == Access::Desktop);
        assert!(json!(saved.info()).get("authorization_revision").is_none());
        if access == Access::Desktop {
            let mut legacy: serde_json::Value = serde_json::from_str(&sealed).unwrap();
            legacy
                .as_object_mut()
                .unwrap()
                .remove("authorization_revision");
            let old = StoredGrant::read(
                app.provider,
                "fixture",
                saved.expires_at_ms(),
                &legacy.to_string(),
            )
            .unwrap();
            assert!(old.token("fixture", &app).is_some());
            assert!(old.authorization_revision().is_none());
            let tokens = exchange::tokens(
                &app,
                json!({"access_token":"initial","expires_in":120,"scope":app.scope(),
                    "refresh_token":"renew"})
                .to_string()
                .as_bytes(),
                crate::unix_time_ms(),
                false,
            )
            .unwrap();
            let mut login = StoredGrant::issue(
                &app,
                "different",
                Some(&["fixture-user"]),
                tokens,
                Some(private.clone()),
            )
            .unwrap();
            login.reuse_desktop_source(&saved).unwrap();
            assert!(login.authorization_revision().is_some());
            assert!(login.authorization_revision() != revision);
            assert!(login.token("fixture", &app) == saved.token("fixture", &app));
        }
        let profile = |grant: &StoredGrant| {
            serde_json::from_str::<serde_json::Value>(&grant.encode().unwrap()).unwrap()["profile"]
                .clone()
        };
        let original = profile(&saved);
        assert_eq!(original["email"], "signed@example.test");
        for mode in ["same", "changed", "narrower", "signed"] {
            let mut old =
                StoredGrant::read(app.provider, "fixture", saved.expires_at_ms(), &sealed).unwrap();
            old.begin_renewal(&app).unwrap();
            let mut reply = json!({"access_token":"rotated","expires_in":3600,"scope":app.scope()});
            if mode == "narrower" {
                reply["scope"] = json!(
                    "openid https://www.googleapis.com/auth/generative-language.peruserquota"
                );
            }
            let lookup = if mode == "signed" {
                reply["id_token"] = json!(sign(json!({"name":"Updated","email_verified":false})));
                (
                    "www.googleapis.com",
                    "GET /oauth2/v3/certs",
                    200,
                    oidc::keys(),
                )
            } else {
                (
                    "www.googleapis.com",
                    "GET /oauth2/v3/userinfo",
                    200,
                    json!({
                        "sub":if mode == "changed" { "other-user" } else { "fixture-user" },
                        "name":"Unsigned","email":"unsigned@example.test","email_verified":true
                    }),
                )
            };
            let (http, peer) = auth_fixture::peer(vec![
                ("oauth2.googleapis.com", "POST /token", 200, reply),
                lookup,
            ])
            .await;
            let tokens = exchange_pinned(
                &app,
                &http,
                &[("refresh_token", "renew")],
                Some(&private),
                None,
                None,
            )
            .await
            .unwrap();
            let result = old.finish_renewal(&app, &http, tokens).await;
            assert_eq!(peer.await.unwrap().len(), 2);
            if mode == "changed" {
                assert_eq!(result.err(), Some(RenewalError::Unconfirmed));
                continue;
            }
            let renewed = result.unwrap();
            assert!(renewed.authorization_revision() == revision);
            let observed = profile(&renewed);
            if mode == "same" {
                assert_eq!(observed, original);
            } else {
                assert_eq!(
                    observed["name"].as_str(),
                    (mode == "signed").then_some("Updated")
                );
                assert!(observed["email"].is_null());
            }
            assert!(
                !serde_json::to_string(&renewed.info())
                    .unwrap()
                    .contains("example.test")
            );
            assert!(renewed.same_principal(&saved));
        }
    }

    #[tokio::test]
    async fn ultra_retries_only_the_nonce_challenge_and_checks_the_signed_identity() {
        let jwks = oidc::keys();
        let app = Application {
            provider: Provider::GoogleUltra,
            client_id: "synthetic-app".into(),
            access: Access::Hosted,
            redirect_uri: Some("http://127.0.0.1:12345/callback".into()),
            extra_usage_disabled: true,
            verify_account: None,
            login_mode: LoginMode::Standard,
        };
        let private = super::key().unwrap();
        let now = crate::unix_time_ms() / 1000;
        let jwt = oidc::sign(&json!({
            "iat":now,"exp":now+300,"sub":"user","nonce":"expected",
            "email":"private@example.test","email_verified":true,"name":"Private name",
            "iss":"https://accounts.google.com","aud":app.client_id
        }));
        for nonce in ["wrong", "expected"] {
            let challenge = json!({"error":"use_dpop_nonce"});
            let tokens = json!({"access_token":"token","expires_in":3600,"scope":app.scope(),"id_token":jwt});
            let (http, peer) = auth_fixture::serve_with_headers(
                vec![
                    (
                        "oauth2.googleapis.com".into(),
                        "POST /token".into(),
                        400,
                        "application/json",
                        challenge.to_string(),
                    ),
                    (
                        "oauth2.googleapis.com".into(),
                        "POST /token".into(),
                        200,
                        "application/json",
                        tokens.to_string(),
                    ),
                    (
                        "www.googleapis.com".into(),
                        "GET /oauth2/v3/certs".into(),
                        200,
                        "application/json",
                        jwks.to_string(),
                    ),
                ],
                "DPoP-Nonce: server-nonce\r\n",
            )
            .await;
            let result = exchange_pinned(
                &app,
                &http,
                &[("code", "fixture")],
                Some(&private),
                Some(nonce),
                None,
            )
            .await;
            assert_eq!(result.is_ok(), nonce == "expected");
            if let Ok(tokens) = result {
                let grant =
                    exchange::complete(&app, &http, "fixture", tokens, Some(private.clone()))
                        .await
                        .unwrap()
                        .unwrap();
                let sealed = grant.encode().unwrap();
                assert!(sealed.contains("private@example.test"));
                assert!(!sealed.contains(&jwt));
                assert!(
                    !serde_json::to_string(&grant.info())
                        .unwrap()
                        .contains("private")
                );
            }
            let sent = peer.await.unwrap();
            for (index, req) in sent.iter().take(2).enumerate() {
                let jwt = req
                    .headers
                    .lines()
                    .find_map(|line| line.strip_prefix("dpop: "))
                    .unwrap();
                let (data, signature) = jwt.rsplit_once('.').unwrap();
                let (head, payload) = data.split_once('.').unwrap();
                let json = |s: &str| {
                    serde_json::from_slice::<serde_json::Value>(&B64.decode(s).unwrap()).unwrap()
                };
                let jwk = &json(head)["jwk"];
                let mut point = vec![4];
                for coordinate in ["x", "y"] {
                    point.extend(B64.decode(jwk[coordinate].as_str().unwrap()).unwrap());
                }
                ring::signature::UnparsedPublicKey::new(
                    &ring::signature::ECDSA_P256_SHA256_FIXED,
                    point,
                )
                .verify(data.as_bytes(), &B64.decode(signature).unwrap())
                .unwrap();
                assert_eq!(json(payload)["htu"], TOKEN);
                assert_eq!(
                    json(payload)["nonce"].as_str(),
                    (index == 1).then_some("server-nonce")
                );
            }
        }
        let cloud = Application {
            provider: Provider::Antigravity,
            ..app.clone()
        };
        let (http, peer) = auth_fixture::peer(vec![
            (
                "oauth2.googleapis.com",
                "POST /token",
                200,
                json!({
                    "access_token":"cloud-token","expires_in":3600,"scope":cloud.scope(),
                    "id_token":jwt, "refresh_token":"cloud-refresh"
                }),
            ),
            (
                "www.googleapis.com",
                "GET /oauth2/v3/certs",
                200,
                jwks.clone(),
            ),
            (
                "cloudcode-pa.googleapis.com",
                "POST /v1internal:loadCodeAssist",
                200,
                json!({"cloudaicompanionProject":{"id":"projects/fixture-project"},
                    "currentTier":{"id":"default"},"paidTier":{"id":"paid-fixture"}}),
            ),
        ])
        .await;
        let tokens = exchange_pinned(
            &cloud,
            &http,
            &[("code", "fixture")],
            None,
            Some("expected"),
            None,
        )
        .await
        .unwrap();
        let mut grant = exchange::complete(&cloud, &http, "fixture", tokens, None)
            .await
            .unwrap()
            .unwrap();
        assert!(!grant.encode().unwrap().contains("private@example.test"));
        let slot: serde_json::Value = serde_json::from_str(&grant.encode().unwrap()).unwrap();
        assert_eq!(slot["profile"]["rate_limit_tier"], "paid-fixture");
        assert!(!json!(grant.info()).to_string().contains("paid-fixture"));
        assert_eq!(
            parts(grant.token("fixture", &cloud).unwrap()),
            Some((
                Provider::Antigravity,
                Some("fixture-project"),
                "cloud-token"
            ))
        );
        assert!(grant.can_renew());
        assert!(
            peer.await.unwrap()[2]
                .headers
                .contains("Bearer cloud-token")
        );
        grant.begin_renewal(&cloud).unwrap();
        let (http, peer) = auth_fixture::peer(vec![
            (
                "oauth2.googleapis.com",
                "POST /token",
                200,
                json!({
                    "access_token":"new-token","expires_in":7200,"scope":cloud.scope()
                }),
            ),
            (
                "www.googleapis.com",
                "GET /oauth2/v3/userinfo",
                200,
                json!({"sub":"user"}),
            ),
            (
                "cloudcode-pa.googleapis.com",
                "POST /v1internal:loadCodeAssist",
                200,
                json!({"cloudaicompanionProject":"another-project","paidTier":{"id":"pro"}}),
            ),
        ])
        .await;
        assert!(grant.renew(&cloud, &http).await.is_err());
        assert_eq!(peer.await.unwrap().len(), 3);
        // Verification must not request Cloud access, offline access or DPoP.
        let verify = Application {
            provider: Provider::Antigravity,
            access: Access::SignIn,
            ..app
        };
        let (_, url) = browser::Pending::start(&verify).unwrap();
        let url = url::Url::parse(&url).unwrap();
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "scope" && v == "openid")
        );
        assert!(!url.query_pairs().any(|(k, _)| k == "access_type"));
        let (http, peer) = auth_fixture::peer(vec![
            ("oauth2.googleapis.com", "POST /token", 200, json!({
                "access_token":"identity-only", "expires_in":3600, "scope":"openid", "id_token":jwt,
            })),
            ("www.googleapis.com", "GET /oauth2/v3/certs", 200, jwks),
        ]).await;
        let tokens = exchange_pinned(
            &verify,
            &http,
            &[("code", "fixture")],
            None,
            Some("expected"),
            None,
        )
        .await
        .unwrap();
        assert!(
            exchange::complete(&verify, &http, "verify", tokens, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!peer.await.unwrap()[0].headers.contains("dpop:"));
    }
}
