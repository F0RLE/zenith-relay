use super::{Nonce, PkceCodeVerifier, token};
use crate::auth::browser;
use jsonwebtoken::jwk::JwkSet;
use oauth2::PkceCodeChallenge;
use reqwest::{Client, Response, header};
use serde::Deserialize;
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
        self.authorize_for(state, nonce, false)
    }

    pub(super) fn authorize_for(
        &self,
        state: &str,
        nonce: Option<&Nonce>,
        email_link: bool,
    ) -> (Url, PkceCodeVerifier) {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut url = Url::parse(&self.registration.authorization_endpoint)
            .expect("validated authorization endpoint");
        let scope = if email_link {
            "openid email"
        } else {
            self.registration.scope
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
        if email_link {
            url.query_pairs_mut().extend_pairs([
                ("max_age", "0"),
                ("claims", r#"{"id_token":{"email":{"essential":true},"email_verified":{"essential":true}}}"#),
            ]);
        }
        (url, verifier)
    }

    pub(crate) async fn subject(
        &self,
        code: &str,
        verifier: PkceCodeVerifier,
        nonce: Option<Nonce>,
    ) -> Result<Zeroizing<String>, Failure> {
        self.verify_subject(code, verifier, nonce, None).await
    }

    pub(super) async fn verify_subject(
        &self,
        code: &str,
        verifier: PkceCodeVerifier,
        nonce: Option<Nonce>,
        email_since: Option<u64>,
    ) -> Result<Zeroizing<String>, Failure> {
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
        let keys: JwkSet = serde_json::from_slice(&bounded_json(response, true).await?)
            .map_err(|_| Unavailable)?;
        if keys.keys.is_empty() || keys.keys.len() > 32 {
            return Err(Unavailable);
        }
        let issuer = s.issuer.as_str();
        token::subject_with_nonce(
            &id,
            &keys,
            &[issuer, s.id_token_issuer_alias.unwrap_or(issuer)],
            &s.client_id,
            nonce.as_ref().map(|n| n.secret().as_str()),
            email_since,
        )
        .map(Zeroizing::new)
    }
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
}

pub(crate) fn callback_fields(
    query: Option<&str>,
    issuer: &str,
) -> Option<(browser::Token, Option<Zeroizing<String>>)> {
    let query = query.filter(|q| q.len() <= 8192)?;
    let cb = serde_urlencoded::from_str::<Callback>(query).ok()?;
    let state = browser::decode(&cb.state)?;
    let code = cb.code.filter(|code| {
        cb.error.is_none()
            && cb.iss.as_deref().is_none_or(|iss| iss == issuer)
            && (1..=2048).contains(&code.len())
            && code.bytes().all(|b| b.is_ascii_graphic())
    });
    Some((state, code.map(Zeroizing::new)))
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
    let mut buf = Zeroizing::new(Vec::new());
    zenith_relay_core::collect_limited_into(response, cap, &mut buf)
        .await
        .map_err(|_| Failure::Unavailable)?;
    Ok(buf)
}
