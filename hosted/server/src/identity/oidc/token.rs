use super::Failure;
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{AlgorithmParameters, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse},
};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    exp: u64,
    iat: i64,
    nbf: Option<u64>,
    nonce: Option<String>,
    azp: Option<String>,
    name: Option<Value>,
    email: Option<Value>,
    email_verified: Option<Value>,
    auth_time: Option<Value>,
}

impl Claims {
    fn verified_email(&self) -> Option<&str> {
        if self.email_verified.as_ref()?.as_bool()? {
            self.email.as_ref()?.as_str()
        } else {
            None
        }
    }
}

pub(in crate::identity) struct VerifiedIdentity {
    pub subject: Zeroizing<String>,
    pub profile_name: Option<String>,
    pub email_name: Option<String>,
}

pub(super) fn read_rsa_keys(body: &[u8]) -> Result<JwkSet, Failure> {
    use Failure::Unavailable;
    #[derive(Deserialize)]
    struct KeySet<'a> {
        #[serde(borrow)]
        keys: Vec<&'a RawValue>,
    }
    #[derive(Deserialize)]
    struct KeyType {
        kty: String,
    }
    let set: KeySet<'_> = serde_json::from_slice(body).map_err(|_| Unavailable)?;
    if set.keys.is_empty() || set.keys.len() > 32 {
        return Err(Unavailable);
    }
    let mut keys = Vec::new();
    for raw in set.keys {
        let kind: KeyType = serde_json::from_str(raw.get()).map_err(|_| Unavailable)?;
        // Providers may advertise curves the verifier cannot deserialize.
        if kind.kty == "RSA" {
            keys.push(serde_json::from_str(raw.get()).map_err(|_| Unavailable)?);
        }
    }
    Ok(JwkSet { keys })
}

#[cfg(test)]
fn subject(
    token: &str,
    keys: &JwkSet,
    issuer: &str,
    client: &str,
    nonce: &str,
) -> Result<String, Failure> {
    verify_identity(token, keys, &[issuer], client, Some(nonce), None)
        .map(|proof| proof.subject.to_string())
}

pub(super) fn verify_identity(
    token: &str,
    keys: &JwkSet,
    issuers: &[&str],
    client: &str,
    nonce: Option<&str>,
    email_since: Option<u64>,
) -> Result<VerifiedIdentity, Failure> {
    use Failure::Denied;
    let header = decode_header(token).map_err(|_| Denied)?;
    if header.alg != Algorithm::RS256 || header.crit.as_ref().is_some_and(|v| !v.is_empty()) {
        return Err(Denied);
    }
    let mut candidates = keys.keys.iter().filter(|key| {
        let common = &key.common;
        matches!(key.algorithm, AlgorithmParameters::RSA(_))
            && common
                .public_key_use
                .as_ref()
                .is_none_or(|v| *v == PublicKeyUse::Signature)
            && common
                .key_operations
                .as_ref()
                .is_none_or(|ops| ops.contains(&KeyOperations::Verify))
            && common
                .key_algorithm
                .is_none_or(|alg| alg == KeyAlgorithm::RS256)
            && header
                .kid
                .as_ref()
                .is_none_or(|kid| common.key_id.as_ref() == Some(kid))
    });
    let key = candidates.next().ok_or(Denied)?;
    if candidates.next().is_some() {
        return Err(Denied);
    }
    let key = DecodingKey::from_jwk(key).map_err(|_| Denied)?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_required_spec_claims(&["iss", "sub", "aud", "exp"]);
    validation.set_issuer(issuers);
    validation.set_audience(&[client]);
    validation.leeway = 0;
    validation.validate_nbf = true;
    let claims = decode::<Claims>(token, &key, &validation)
        .map_err(|_| Denied)?
        .claims;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Failure::Unavailable)?
        .as_secs();
    let audience = match &claims.aud {
        Audience::One(value) => value == client,
        Audience::Many(values) => values.len() == 1 && values[0] == client,
    };
    if !issuers.contains(&claims.iss.as_str())
        || !audience
        || claims.exp <= now
        || claims.azp.as_deref().is_some_and(|azp| azp != client)
        || !(now as i64 - 210..=now as i64 + 30).contains(&claims.iat)
        || claims.nbf.is_some_and(|nbf| nbf > now)
        || nonce.is_some_and(|expected| {
            !claims
                .nonce
                .as_deref()
                .is_some_and(|actual| bool::from(actual.as_bytes().ct_eq(expected.as_bytes())))
        })
        || email_since.is_some_and(|since| {
            !claims
                .verified_email()
                .is_some_and(|email| !email.trim().is_empty())
                || !claims
                    .auth_time
                    .as_ref()
                    .and_then(Value::as_u64)
                    .is_some_and(|time| {
                        time >= since.saturating_sub(30) && time <= claims.iat as u64
                    })
        })
        || !(1..=255).contains(&claims.sub.len())
        || !claims
            .sub
            .bytes()
            .all(|b| b.is_ascii() && !b.is_ascii_control())
    {
        return Err(Denied);
    }
    let profile_name = claims
        .name
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|name| super::super::account::display_name(name).ok().flatten())
        .map(str::to_owned);
    let email_name = claims
        .verified_email()
        .and_then(super::super::account::email_display_name)
        .map(str::to_owned);
    Ok(VerifiedIdentity {
        subject: Zeroizing::new(claims.sub),
        profile_name,
        email_name,
    })
}

#[cfg(test)]
mod tests;
