//! Device-account evidence. No caller-supplied URL, unverified JWT
//! claim, device ID or display field can grant a second slot.
use super::{Application, INVALID, Provider, Result, exchange, valid};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{AlgorithmParameters, EllipticCurve, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse},
};
use reqwest::Client;
use serde::{Deserialize, de::IgnoredAny};
use sha2::{Digest, Sha256};

pub(super) const GROK_PROFILE: &str = "https://auth.x.ai/oauth2/userinfo";
pub(super) const GROK_KEYS: &str = "https://auth.x.ai/.well-known/jwks.json";

#[derive(Deserialize)]
struct KimiUser {
    user_id: String,
    error: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
    iss: Option<String>,
    error: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    iss: String,
    aud: serde_json::Value,
    azp: Option<String>,
    iat: u64,
    exp: u64,
    at_hash: Option<String>,
}

async fn signed_subject(
    http: &Client,
    jwt: &str,
    app: &Application,
    access: &str,
) -> Result<String> {
    let header = decode_header(jwt).map_err(|_| INVALID)?;
    let kid = header.kid.filter(|s| valid(s, 256)).ok_or(INVALID)?;
    if header.alg != Algorithm::ES256 || header.crit.is_some_and(|v| !v.is_empty()) {
        return Err(INVALID);
    }
    let keys: JwkSet = exchange::read(
        http,
        http.get(GROK_KEYS)
            .headers(super::client::headers(Provider::GrokBuild)),
    )
    .await?;
    let mut matching = keys
        .keys
        .iter()
        .filter(|k| k.common.key_id.as_ref() == Some(&kid));
    let key = matching.next().ok_or(INVALID)?;
    let common = &key.common;
    if matching.next().is_some()
        || !matches!(&key.algorithm, AlgorithmParameters::EllipticCurve(ec) if ec.curve == EllipticCurve::P256)
        || common
            .key_algorithm
            .is_some_and(|a| a != KeyAlgorithm::ES256)
        || common
            .public_key_use
            .as_ref()
            .is_some_and(|u| *u != PublicKeyUse::Signature)
        || common
            .key_operations
            .as_ref()
            .is_some_and(|ops| !ops.contains(&KeyOperations::Verify))
    {
        return Err(INVALID);
    }
    let key = DecodingKey::from_jwk(key).map_err(|_| INVALID)?;
    let mut policy = Validation::new(Algorithm::ES256);
    let issuer = Provider::GrokBuild.token_origin();
    let client = app.client_id.as_str();
    policy.set_issuer(&[issuer]);
    policy.set_audience(&[client]);
    policy.set_required_spec_claims(&["iss", "aud", "exp", "sub"]);
    policy.validate_nbf = true;
    policy.leeway = 0;
    let claims = decode::<Claims>(jwt, &key, &policy)
        .map_err(|_| INVALID)?
        .claims;
    let now = crate::unix_time_ms() / 1000;
    let audience = claims.aud == client
        || claims
            .aud
            .as_array()
            .is_some_and(|v| v.len() == 1 && v[0] == client);
    if claims.iss != issuer
        || !audience
        || claims.azp.as_deref().is_some_and(|party| party != client)
        || !(now.saturating_sub(300)..=now + 60).contains(&claims.iat)
        || claims.exp <= now.max(claims.iat)
        || !valid(&claims.sub, 255)
        || claims
            .at_hash
            .is_some_and(|hash| hash != B64.encode(&Sha256::digest(access.as_bytes())[..16]))
    {
        return Err(INVALID);
    }
    Ok(claims.sub)
}

pub(super) async fn subject(
    app: &Application,
    http: &Client,
    tokens: &exchange::Tokens,
) -> Result<String> {
    let access = tokens.access.as_str();
    match app.provider {
        Provider::KimiAi | Provider::KimiCom => {
            let base = app.provider.route().ok_or(INVALID)?.base_url;
            let profile: KimiUser = exchange::read(
                http,
                http.get(format!("{base}/me"))
                    .headers(tokens.device.as_ref().ok_or(INVALID)?.headers())
                    .bearer_auth(access),
            )
            .await?;
            // Workspace-scoped, not a global person or email.
            profile
                .error
                .is_none()
                .then_some(profile.user_id)
                .ok_or(INVALID)
        }
        Provider::GrokBuild => {
            // Device login requires a signed ID token. A refresh may omit it;
            // the bearer must still prove the original subject via UserInfo.
            let signed = match &tokens.id_token {
                Some(token) => Some(signed_subject(http, token, app, access).await?),
                None => None,
            };
            let profile: UserInfo = exchange::read(
                http,
                http.get(GROK_PROFILE)
                    .headers(super::client::headers(Provider::GrokBuild))
                    .bearer_auth(access),
            )
            .await?;
            if profile.error.is_some()
                || profile
                    .iss
                    .is_some_and(|issuer| issuer != app.provider.token_origin())
                || signed.is_some_and(|sub| sub != profile.sub)
            {
                return Err(INVALID);
            }
            Ok(profile.sub)
        }
        _ => Err(INVALID),
    }
}
