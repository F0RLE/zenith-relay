use super::{Nonce, PkceCodeVerifier, token};
use crate::auth::browser;
use oauth2::PkceCodeChallenge;
use reqwest::{Client, Response, header};
use serde::Deserialize;
use std::io::Read;
use std::time::Duration;
use url::Url;
use zeroize::Zeroizing;

pub(crate) struct Registration {
    pub issuer: String,
    pub id_token_issuer_alias: Option<&'static str>,
    pub client_id: String,
    pub scope: &'static str,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

pub(crate) enum TokenAuth {
    Public,
    SecretPost(Zeroizing<String>),
    SecretBasic(Zeroizing<String>),
}

pub(crate) enum Failure {
    Denied,
    Unavailable,
}

#[derive(Clone, Copy)]
pub(in crate::identity) enum RequestedClaims {
    Default,
    Email,
    FreshEmail,
    GoogleProfile,
    TelegramProfile,
}

pub(crate) struct Wire {
    pub registration: Registration,
    redirect: String,
    auth: TokenAuth,
    http: Client,
}

impl Wire {
    pub(crate) fn new(
        registration: Registration,
        redirect: String,
        auth: TokenAuth,
    ) -> Result<Self, &'static str> {
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "cannot configure identity transport")?;
        Ok(Self {
            registration,
            redirect,
            auth,
            http,
        })
    }

    pub(crate) fn authorize(&self, state: &str, nonce: Option<&Nonce>) -> (Url, PkceCodeVerifier) {
        self.authorize_for(state, nonce, RequestedClaims::Default)
    }

    pub(in crate::identity) fn authorize_for(
        &self,
        state: &str,
        nonce: Option<&Nonce>,
        claims: RequestedClaims,
    ) -> (Url, PkceCodeVerifier) {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut url = Url::parse(&self.registration.authorization_endpoint)
            .expect("validated authorization endpoint");
        let scope = match claims {
            RequestedClaims::Default => self.registration.scope,
            RequestedClaims::Email | RequestedClaims::FreshEmail => "openid email",
            RequestedClaims::GoogleProfile => "openid profile email",
            RequestedClaims::TelegramProfile => "openid profile",
        };
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.registration.client_id.as_str()),
            ("redirect_uri", &self.redirect),
            ("response_type", "code"),
            ("scope", scope),
            ("state", state),
            ("code_challenge_method", "S256"),
            ("code_challenge", challenge.as_str()),
        ]);
        if let Some(nonce) = nonce {
            url.query_pairs_mut().append_pair("nonce", nonce.secret());
        }
        match claims {
            RequestedClaims::Default
            | RequestedClaims::GoogleProfile
            | RequestedClaims::TelegramProfile => (),
            RequestedClaims::Email => {
                url.query_pairs_mut().append_pair(
                    "claims",
                    r#"{"id_token":{"email":null,"email_verified":null}}"#,
                );
            }
            RequestedClaims::FreshEmail => {
                let claims = r#"{"id_token":{"email":{"essential":true},"email_verified":{"essential":true}}}"#;
                url.query_pairs_mut()
                    .extend_pairs([("max_age", "0"), ("claims", claims)]);
            }
        }
        (url, verifier)
    }

    pub(crate) async fn subject(
        &self,
        code: &str,
        verifier: PkceCodeVerifier,
        nonce: Option<Nonce>,
    ) -> Result<Zeroizing<String>, Failure> {
        self.verify_identity(code, verifier, nonce, None)
            .await
            .map(|proof| proof.subject)
    }

    pub(in crate::identity) async fn verify_identity(
        &self,
        code: &str,
        verifier: PkceCodeVerifier,
        nonce: Option<Nonce>,
        email_since: Option<u64>,
    ) -> Result<token::VerifiedIdentity, Failure> {
        use Failure::*;
        let s = &self.registration;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", s.client_id.as_str()),
            ("redirect_uri", self.redirect.as_str()),
            ("code_verifier", verifier.secret()),
        ];
        let mut request = self
            .http
            .post(&s.token_endpoint)
            .header(header::ACCEPT, "application/json");
        match &self.auth {
            TokenAuth::Public => (),
            TokenAuth::SecretPost(secret) => form.push(("client_secret", secret.as_str())),
            TokenAuth::SecretBasic(secret) => {
                request = request.basic_auth(&s.client_id, Some(secret.as_str()));
            }
        }
        let response = request.form(&form).send().await.map_err(|_| Unavailable)?;
        if response.status() == reqwest::StatusCode::BAD_REQUEST {
            return Err(Denied);
        }
        #[derive(Deserialize)]
        struct Exchange {
            id_token: String,
        }
        let bytes = bounded_json(response, false).await?;
        let Exchange { id_token } = serde_json::from_slice(&bytes).map_err(|_| Denied)?;
        let id = Zeroizing::new(id_token);
        let response = self
            .http
            .get(&s.jwks_uri)
            .header(header::ACCEPT, "application/json, application/jwk-set+json")
            .send()
            .await
            .map_err(|_| Unavailable)?;
        let keys = token::read_rsa_keys(&bounded_json(response, true).await?)?;
        let issuer = s.issuer.as_str();
        token::verify_identity(
            &id,
            &keys,
            &[issuer, s.id_token_issuer_alias.unwrap_or(issuer)],
            &s.client_id,
            nonce.as_ref().map(|n| n.secret().as_str()),
            email_since,
        )
    }
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
}

pub(in crate::identity) enum CallbackError {
    Cancelled,
    Unavailable,
    Invalid,
}

pub(crate) fn callback_fields(
    query: Option<&str>,
    issuer: &str,
) -> Option<(browser::Token, Option<Zeroizing<String>>)> {
    callback_fields_with(query, issuer, browser::decode).map(|(state, code)| (state, code.ok()))
}

pub(in crate::identity) fn callback_fields_with<T>(
    query: Option<&str>,
    issuer: &str,
    decode: impl FnOnce(&str) -> Option<T>,
) -> Option<(T, Result<Zeroizing<String>, CallbackError>)> {
    let query = query.filter(|q| q.len() <= 8192)?;
    let cb = serde_urlencoded::from_str::<Callback>(query).ok()?;
    let state = decode(&cb.state)?;
    let result = match (cb.code, cb.error.as_deref()) {
        _ if cb.iss.as_deref().is_some_and(|iss| iss != issuer) => Err(CallbackError::Invalid),
        (Some(code), None)
            if (1..=2048).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Ok(Zeroizing::new(code))
        }
        (None, Some("access_denied")) => Err(CallbackError::Cancelled),
        (None, Some("temporarily_unavailable" | "server_error")) => Err(CallbackError::Unavailable),
        _ => Err(CallbackError::Invalid),
    };
    Some((state, result))
}

async fn bounded_json(response: Response, jwks: bool) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let ct = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim);
    let cap = if jwks { 65536 } else { 32768 };
    if !response.status().is_success()
        || !(ct == Some("application/json") || jwks && ct == Some("application/jwk-set+json"))
    {
        return Err(Failure::Unavailable);
    }
    let mut encodings = response.headers().get_all(header::CONTENT_ENCODING).iter();
    let gzip = match (encodings.next(), encodings.next()) {
        (None, None) => false,
        (Some(value), None) => match value.to_str().ok().map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("identity") => false,
            Some(value) if value.eq_ignore_ascii_case("gzip") => true,
            _ => return Err(Failure::Unavailable),
        },
        _ => return Err(Failure::Unavailable),
    };
    let mut buf = Zeroizing::new(Vec::new());
    zenith_relay_core::collect_limited_into(response, cap, &mut buf)
        .await
        .map_err(|_| Failure::Unavailable)?;
    if gzip {
        decode_gzip(&buf, cap)
    } else {
        Ok(buf)
    }
}

fn decode_gzip(body: &[u8], cap: usize) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let mut decoded = Zeroizing::new(Vec::new());
    flate2::read::MultiGzDecoder::new(body)
        .take((cap + 1) as u64)
        .read_to_end(&mut decoded)
        .map_err(|_| Failure::Unavailable)?;
    if decoded.len() > cap {
        return Err(Failure::Unavailable);
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn gzip_identity_response_checks_the_decoded_size_and_integrity() {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let original = [b'a'; 4096];
        gzip.write_all(&original).unwrap();
        let bytes = gzip.finish().unwrap();
        assert!(decode_gzip(&bytes, original.len()).is_ok_and(|data| data.as_slice() == original));
        assert!(decode_gzip(&bytes, original.len() - 1).is_err());
        assert!(decode_gzip(&bytes[..bytes.len() - 1], original.len()).is_err());
    }
}
