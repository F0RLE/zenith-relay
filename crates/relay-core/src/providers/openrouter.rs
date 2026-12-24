//! OpenRouter's headless PKCE flow returns a spending key, not a reusable
//! browser session or an included subscription. Only the challenge is public.
use super::attempts::nonce;
use super::connectors::{
    AccountConnector, AccountConnectorDescriptor, AccountProviderFamily, AccountSignInFlow,
    eligible_pool_grant,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const API_ROOT: &str = "https://openrouter.ai/api/v1";
const TTL: Duration = Duration::from_secs(600);

#[derive(Clone, Copy)]
pub(super) struct OpenRouter;

/// The authorization code is exchanged for a metered key. Only the provider
/// response can construct this grant; the source later stores the key itself.
pub(super) struct HeadlessGrant(Zeroizing<String>);

impl AccountConnector for OpenRouter {
    type Grant = HeadlessGrant;

    fn connector_id(self) -> &'static str {
        "openrouter.headless_pkce"
    }

    fn descriptor(self) -> AccountConnectorDescriptor {
        AccountConnectorDescriptor {
            id: self.connector_id().into(),
            provider_family: AccountProviderFamily::Openrouter,
            oauth_client_kind: None,
            sign_in_flow: AccountSignInFlow::HeadlessPkce,
            alternate_flows: Vec::new(),
        }
    }

    fn owns_grant(self, binding: &str, grant: &HeadlessGrant) -> bool {
        binding == API_ROOT
            && grant
                .0
                .strip_prefix("sk-or-")
                .is_some_and(|s| !s.is_empty())
    }

    fn permits_pool(self, grant: &HeadlessGrant) -> bool {
        grant.0.len() <= 1024 && grant.0.bytes().all(|b| b.is_ascii_graphic())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Challenge {
    pub attempt_id: String,
    pub authorization_url: String,
    pub expires_in_seconds: u64,
}

pub struct Pending {
    verifier: Zeroizing<String>,
    expires: Instant,
}

impl Pending {
    pub fn begin() -> (Self, Challenge) {
        let verifier = Zeroizing::new(nonce());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let pending = Pending {
            verifier,
            expires: Instant::now() + TTL,
        };
        let challenge = Challenge {
            attempt_id: nonce(),
            authorization_url: format!(
                "https://openrouter.ai/auth?code_challenge={challenge}&code_challenge_method=S256&key_label=Zenith%20Relay"
            ),
            expires_in_seconds: TTL.as_secs(),
        };
        (pending, challenge)
    }

    pub fn deadline(&self) -> Instant {
        self.expires
    }
}

#[derive(Serialize)]
struct Exchange<'a> {
    code: &'a str,
    code_verifier: &'a str,
    code_challenge_method: &'static str,
}

#[derive(Deserialize)]
struct Issued {
    key: String,
    error: Option<serde::de::IgnoredAny>,
}

const FAILED: &str = "OpenRouter authorization failed";

fn issued_key(body: &[u8]) -> Result<Zeroizing<String>, &'static str> {
    let issued: Issued = serde_json::from_slice(body).map_err(|_| FAILED)?;
    let grant = HeadlessGrant(Zeroizing::new(issued.key));
    if issued.error.is_some() || !eligible_pool_grant(OpenRouter, API_ROOT, &grant) {
        return Err(FAILED);
    }
    Ok(grant.0)
}

impl Pending {
    pub async fn exchange(
        self,
        code: &str,
        proxy_url: Option<&str>,
    ) -> Result<Zeroizing<String>, &'static str> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(12));
        if let Some(proxy) = proxy_url {
            builder = crate::ProxyConfig::parse(proxy)
                .map_err(|_| FAILED)?
                .apply(builder);
        }
        self.exchange_with_client(code, &builder.build().map_err(|_| FAILED)?)
            .await
    }

    /// Hosted supplies its pinned, no-redirect transport. The issuer and
    /// endpoint are still fixed by the connector rather than the caller.
    pub async fn exchange_with_client(
        self,
        code: &str,
        client: &reqwest::Client,
    ) -> Result<Zeroizing<String>, &'static str> {
        if self.expires <= Instant::now()
            || code.is_empty()
            || code.len() > 2048
            || !code.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(FAILED);
        }
        let request = client
            .post(format!("{API_ROOT}/auth/keys"))
            .json(&Exchange {
                code,
                code_verifier: &self.verifier,
                code_challenge_method: "S256",
            });
        use crate::scheduler::refresh::http::{HttpClass, management_http_gate};
        let (response, _permit) = management_http_gate()
            .send_if_current(client, request, HttpClass::Auth, || {
                Instant::now() < self.expires
            })
            .await
            .map_err(|_| FAILED)?;
        if !response.status().is_success() {
            return Err(FAILED);
        }
        let body = Zeroizing::new(
            crate::collect_limited(response, 8192)
                .await
                .map_err(|_| FAILED)?,
        );
        if Instant::now() >= self.expires {
            return Err(FAILED);
        }
        issued_key(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::attempts::{Attempts, LoginScope};

    fn start(attempts: &Attempts<Pending>) -> Challenge {
        let (pending, challenge) = Pending::begin();
        let deadline = pending.deadline();
        let reservation = attempts
            .start(LoginScope::source(OpenRouter, false))
            .unwrap();
        assert!(reservation.publish(&challenge.attempt_id, pending, deadline));
        challenge
    }

    #[tokio::test]
    async fn tls_redemption_matches_the_displayed_challenge_and_never_replays_on_errors() {
        use serde_json::json;
        let attempts = Attempts::default();
        for status in [200, 401, 403, 429, 503] {
            let (http, captured) = crate::providers::auth_fixture::peer(vec![(
                "openrouter.ai",
                "POST /api/v1/auth/keys",
                status,
                json!({"key":"sk-or-test"}),
            )])
            .await;
            let challenge = start(&attempts);
            let (_claim, pending, _) = attempts.take(None, &challenge.attempt_id).unwrap();
            let result = pending.exchange_with_client("synthetic-code", &http).await;
            assert_eq!(result.is_ok(), status == 200);
            assert!(attempts.take(None, &challenge.attempt_id).is_err());
            let sent = captured.await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
            let verifier = body["code_verifier"].as_str().unwrap();
            let hash = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            assert!(
                challenge
                    .authorization_url
                    .contains(&format!("code_challenge={hash}&"))
            );
            assert_eq!(body["code"], "synthetic-code");
            assert_eq!(body["code_challenge_method"], "S256");
            assert!(
                !sent[0]
                    .headers
                    .to_ascii_lowercase()
                    .contains("authorization:")
            );
        }
    }

    #[test]
    fn attempts_are_instance_bound_one_time_expiring_and_never_serialize_the_verifier() {
        let attempts = Attempts::default();
        let first = start(&attempts);
        let second = start(&attempts);
        assert!(attempts.take(None, &first.attempt_id).is_ok());
        let other = Attempts::<Pending>::default();
        assert!(other.take(None, &second.attempt_id).is_err());
        let (_claim, pending, _) = attempts.take(None, &second.attempt_id).unwrap();
        assert!(
            !serde_json::to_string(&second)
                .unwrap()
                .contains(pending.verifier.as_str())
        );
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier.as_bytes()));
        assert!(
            second
                .authorization_url
                .contains(&format!("code_challenge={challenge}&"))
        );
        assert!(attempts.take(None, &second.attempt_id).is_err());
        let (expired, challenge) = Pending::begin();
        let start = attempts
            .start(LoginScope::source(OpenRouter, false))
            .unwrap();
        assert!(!start.publish(&challenge.attempt_id, expired, Instant::now()));
    }

    #[test]
    fn exchange_commit_is_once_only_and_cancellable_until_storage() {
        let attempts = Attempts::default();
        let first = start(&attempts).attempt_id;
        let (mut cancelled, _, _) = attempts.take(None, &first).unwrap();
        let second = start(&attempts).attempt_id;
        assert!(attempts.cancel(None, &first));
        assert!(!cancelled.accept_reply(None));
        let (mut second, _, _) = attempts.take(None, &second).unwrap();
        assert!(second.accept_reply(None));
        assert!(!second.accept_reply(None));
    }

    #[test]
    fn exchange_accepts_only_a_single_printable_issued_key() {
        assert!(issued_key(br#"{"key":"sk-or-test","user_id":"fixture"}"#).is_ok());
        let grant = HeadlessGrant(Zeroizing::new("sk-or-fixture".to_owned()));
        assert!(eligible_pool_grant(OpenRouter, API_ROOT, &grant));
        assert!(!eligible_pool_grant(
            OpenRouter,
            "https://example.invalid",
            &grant
        ));
        assert!(
            super::super::connectors::account_sign_in(OpenRouter.connector_id(), None).is_none()
        );
        for reply in [
            r#"{"key":"sk-or-test","error":"denied"}"#,
            r#"{"key":"sk-or-"}"#,
            r#"{"key":"sk-or-test","key":"sk-or-another"}"#,
            r#"{"key":"sk-or-test\n"}"#,
            r#"{"key":"other"}"#,
            r#"{"error":"secret response"}"#,
        ] {
            assert_eq!(issued_key(reply.as_bytes()).err(), Some(FAILED));
        }
    }
}
