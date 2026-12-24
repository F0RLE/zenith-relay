//! Issuer-specific challenge validation around the common device poller.
use super::{Attempt, Challenge, EXPIRED, FAILED, IssuedCode, Outcome, Reply, Step};
use crate::providers::partner::{
    Application, Provider, client,
    exchange::{self, Tokens},
    kimi::Device,
};
use serde::Deserialize;
use url::Url;

pub(crate) struct SignIn {
    attempt: Attempt,
    token_url: String,
    device: Option<Device>,
}

fn verification(provider: Provider, uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    if uri.len() > 1024
        || url.scheme() != "https"
        || url.port().is_some()
        || crate::url_has_userinfo(&url)
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str() != uri
    {
        return false;
    }
    let Some(host) = url.domain() else {
        return false;
    };
    match provider {
        Provider::KimiAi => matches!(host, "auth.kimi.ai" | "kimi.ai" | "www.kimi.ai"),
        Provider::KimiCom => matches!(host, "auth.kimi.com" | "kimi.com" | "www.kimi.com"),
        Provider::MuseCode => matches!(
            host,
            "auth.meta.com" | "www.meta.com" | "meta.com" | "meta.ai" | "www.meta.ai"
        ),
        Provider::GrokBuild => matches!(host, "auth.x.ai" | "accounts.x.ai" | "x.ai" | "grok.com"),
        Provider::Copilot => uri == "https://github.com/login/device",
        _ => false,
    }
}

// Kimi may supply only a prefilled link. Validate its page separately and
// allow only the public code, never a redirect or an opaque query string.
fn kimi_challenge(provider: Provider, body: &[u8]) -> Option<IssuedCode> {
    #[derive(Deserialize)]
    struct KimiCode {
        #[serde(flatten)]
        code: IssuedCode,
        verification_uri_complete: Option<String>,
    }
    let KimiCode {
        mut code,
        verification_uri_complete,
    } = serde_json::from_slice(body).ok()?;
    let page = if let Some(link) = &verification_uri_complete {
        let (page, query) = link.split_once('?')?;
        if link.len() > 1024
            || query.strip_prefix("user_code=")? != code.user_code
            || !code
                .user_code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || (!code.verification_uri.is_empty() && code.verification_uri != page)
        {
            return None;
        }
        page
    } else {
        &code.verification_uri
    };
    if !verification(provider, page)
        || page.contains('%')
        || page.contains(&code.device_code)
        || code.user_code.contains(&code.device_code)
    {
        return None;
    }
    if let Some(link) = verification_uri_complete {
        code.verification_uri = link;
    }
    Some(code)
}

impl SignIn {
    pub(crate) fn deadline(&self) -> std::time::Instant {
        self.attempt.expires
    }

    #[cfg(test)]
    pub(crate) async fn start(
        app: &Application,
        http: &reqwest::Client,
    ) -> Result<(Self, Challenge), &'static str> {
        Self::start_with_account(app, http, None).await
    }

    pub(crate) async fn start_for_account(
        app: &Application,
        http: &reqwest::Client,
        account_key: &str,
    ) -> Result<(Self, Challenge), &'static str> {
        Self::start_with_account(app, http, Some(account_key)).await
    }

    async fn start_with_account(
        app: &Application,
        http: &reqwest::Client,
        account_key: Option<&str>,
    ) -> Result<(Self, Challenge), &'static str> {
        let (endpoint, token_url) = exchange::device_endpoints(app, http).await?;
        let device = account_key
            .and_then(|key| Device::for_account(app.provider, key))
            .or_else(|| Device::for_login(app.provider));
        let headers = device
            .as_ref()
            .map(Device::headers)
            .unwrap_or_else(|| client::headers(app.provider));
        let (started, body) =
            Attempt::challenge(&app.client_id, http, &endpoint, app.scope(), headers).await?;
        let mut code = if matches!(app.provider, Provider::KimiAi | Provider::KimiCom) {
            kimi_challenge(app.provider, &body).ok_or(FAILED)?
        } else {
            let code: IssuedCode = serde_json::from_slice(&body).map_err(|_| FAILED)?;
            if !verification(app.provider, &code.verification_uri) {
                return Err(FAILED);
            }
            code
        };
        code.interval = Some(code.interval.unwrap_or(5).max(5));
        let (attempt, challenge) = Attempt::new(app.client_id.clone(), started, code)?;
        Ok((
            Self {
                attempt,
                token_url,
                device,
            },
            challenge,
        ))
    }

    pub(crate) async fn advance(
        &mut self,
        app: &Application,
        id: &str,
        http: &reqwest::Client,
    ) -> Result<Result<Tokens, u64>, &'static str> {
        let poll = match self.attempt.claim(id)? {
            Step::Wait(wait) => return Ok(Err(wait)),
            Step::Send(poll) => poll,
        };
        let headers = self
            .device
            .as_ref()
            .map(Device::headers)
            .unwrap_or_else(|| client::headers(app.provider));
        let outcome = poll
            .request(http, &self.token_url, headers, |status, body, started| {
                decode(app, status, body, started)
            })
            .await;
        let mut result = self.attempt.accept_typed(Reply {
            id: poll.id,
            outcome,
        })?;
        if let Ok(tokens) = &mut result {
            tokens.device = self.device.clone();
        }
        Ok(result)
    }
}

fn decode(
    app: &Application,
    status: u16,
    body: &[u8],
    started: u64,
) -> Result<Outcome<Tokens>, &'static str> {
    #[derive(Deserialize)]
    struct Envelope {
        error: Option<String>,
        interval: Option<u64>,
        access_token: Option<serde::de::IgnoredAny>,
    }
    let envelope: Envelope = serde_json::from_slice(body).map_err(|_| FAILED)?;
    if let Some(error) = envelope.error {
        if envelope.access_token.is_some()
            || !(matches!(status, 400 | 429)
                || status == 200
                    && matches!(
                        app.provider,
                        Provider::Copilot
                            | Provider::KimiAi
                            | Provider::KimiCom
                            | Provider::MuseCode
                    ))
        {
            return Err(FAILED);
        }
        return match error.as_str() {
            "authorization_pending" if status != 429 => Ok(Outcome::Pending),
            "slow_down" if envelope.interval.unwrap_or_default() <= 3600 => {
                Ok(Outcome::SlowDown(envelope.interval.unwrap_or_default()))
            }
            "access_denied" | "authorization_declined" => Err("device authorization denied"),
            "expired_token" => Err(EXPIRED),
            _ => Err(FAILED),
        };
    }
    if status != 200 {
        return Err(FAILED);
    }
    exchange::tokens(app, body, started, false).map(Outcome::Authorized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::auth_fixture;
    use serde_json::json;

    #[tokio::test]
    async fn kimi_complete_link_must_match_the_region_and_public_code() {
        for (provider, host, other) in [
            (Provider::KimiAi, "auth.kimi.ai", "auth.kimi.com"),
            (Provider::KimiCom, "auth.kimi.com", "auth.kimi.ai"),
        ] {
            let app: Application = serde_json::from_value(json!({
                "provider":provider,"client_id":"fixture","access":"desktop","extra_usage_disabled":true
            }))
            .unwrap();
            let uri = format!("https://{host}/verify");
            let complete = format!("{uri}?user_code=AB-CD");
            let links = [
                complete.clone(),
                format!("https://{other}/verify?user_code=AB-CD"),
                format!("{uri}?user_code=wrong"),
                format!("{complete}&user_code=AB-CD"),
                format!("{complete}&redirect=https://other.invalid"),
                format!("{complete}#device"),
                format!("{uri}/issuer-secret?user_code=AB-CD"),
                format!("{uri}/%69ssuer-secret?user_code=AB-CD"),
                format!("{uri}/{}?user_code=AB-CD", "x".repeat(983)),
            ];
            let steps = links
                .iter()
                .map(|link| {
                    let body = json!({
                        "verification_uri_complete":link,"user_code":"AB-CD",
                        "device_code":"issuer-secret","expires_in":300
                    });
                    (host, "POST /api/oauth/device_authorization", 200, body)
                })
                .collect();
            let (http, peer) = auth_fixture::peer(steps).await;
            let (_, challenge) = SignIn::start(&app, &http).await.unwrap();
            assert_eq!(challenge.verification_uri, complete);
            assert_eq!(challenge.user_code, "AB-CD");
            for _ in &links[1..] {
                assert!(SignIn::start(&app, &http).await.is_err());
            }
            assert_eq!(peer.await.unwrap().len(), links.len());
            let mismatch = json!({
                "verification_uri_complete":complete,"verification_uri":format!("{uri}/other"),
                "user_code":"AB-CD","device_code":"issuer-secret","expires_in":300
            });
            assert!(kimi_challenge(provider, mismatch.to_string().as_bytes()).is_none());
        }
    }

    #[tokio::test]
    async fn regional_challenges_only_poll_the_issuing_host_and_obey_the_interval() {
        for (name, host, profile) in [
            ("kimi_ai", "auth.kimi.ai", "api.kimi.ai"),
            ("kimi_com", "auth.kimi.com", "api.kimi.com"),
        ] {
            let app: Application = serde_json::from_value(json!({
                "provider":name,"client_id":"fixture","access":"desktop","extra_usage_disabled":true
            }))
            .unwrap();
            let identity = || {
                (
                    profile,
                    "GET /coding/v1/me",
                    200,
                    json!({"user_id":"owner"}),
                )
            };
            let (http, server) = auth_fixture::peer(vec![
                (
                    host,
                    "POST /api/oauth/device_authorization",
                    200,
                    json!({
                        "verification_uri":format!("https://{host}/verify"),"expires_in":300,
                        "device_code":"private-device","user_code":"user-code","interval":7
                    }),
                ),
                (
                    host,
                    "POST /api/oauth/token",
                    400,
                    json!({"error":"slow_down"}),
                ),
                (
                    host,
                    "POST /api/oauth/token",
                    200,
                    json!({
                        "access_token":"issued","expires_in":3600,"refresh_token":"refresh"
                    }),
                ),
                identity(),
                (
                    host,
                    "POST /api/oauth/token",
                    200,
                    json!({"access_token":"renewed","expires_in":7200,"refresh_token":"rotated"}),
                ),
                identity(),
            ])
            .await;
            let (mut login, challenge) = SignIn::start(&app, &http).await.unwrap();
            assert!(
                !serde_json::to_string(&challenge)
                    .unwrap()
                    .contains("private-device")
            );
            let id = &challenge.attempt_id;
            assert!(login.advance(&app, id, &http).await.unwrap().is_err());
            login.attempt.next = std::time::Instant::now();
            assert!(matches!(login.advance(&app, id, &http).await, Ok(Err(wait)) if wait >= 12));
            login.attempt.next = std::time::Instant::now();
            let issued = login.advance(&app, id, &http).await.unwrap().unwrap();
            assert!(login.advance(&app, id, &http).await.is_err());
            let grant = exchange::complete(&app, &http, "source", issued, None)
                .await
                .unwrap()
                .unwrap();
            let mut reopened = crate::providers::partner::StoredGrant::read(
                app.provider,
                "source",
                grant.expires_at_ms(),
                &grant.encode().unwrap(),
            )
            .unwrap();
            reopened.begin_renewal(&app).unwrap();
            let renewed = reopened.renew(&app, &http).await.unwrap();
            let key = renewed.token("source", &app).unwrap();
            assert_eq!(
                crate::providers::partner::bearer(key),
                Some((app.provider, "renewed"))
            );
            let device = Device::from_grant(key).unwrap().headers();
            let device_id = device["x-msh-device-id"].to_str().unwrap();
            assert!(device["x-msh-device-id"].is_sensitive());
            assert!(
                !serde_json::to_string(&challenge)
                    .unwrap()
                    .contains(device_id)
            );
            let sent = server.await.unwrap();
            assert_eq!(sent[0].form()["client_id"], "fixture");
            assert_eq!(sent[2].form()["device_code"], "private-device");
            assert!(sent[3].headers.contains("Bearer issued"));
            assert_eq!(sent[4].form()["refresh_token"], "refresh");
            assert!(sent[5].headers.contains("Bearer renewed"));
            for request in sent {
                assert!(request.headers.lines().any(|line| {
                    line.eq_ignore_ascii_case(&format!("x-msh-device-id: {device_id}"))
                }));
                assert!(request.headers.contains("kimi-code-cli/2.10.1"));
                assert!(request.headers.contains("kimi_code_cli"));
            }
        }
    }

    #[test]
    fn no_cross_region_codes_and_only_issuer_specific_pending_responses() {
        let app = |provider: Provider| {
            serde_json::from_value(json!({"provider":provider, "access":"desktop"})).unwrap()
        };
        for provider in [Provider::KimiAi, Provider::KimiCom] {
            let poll = |status, body| decode(&app(provider), status, body, 0);
            for status in [200, 400] {
                assert!(matches!(
                    poll(status, br#"{"error":"authorization_pending"}"#),
                    Ok(Outcome::Pending)
                ));
                assert_eq!(
                    poll(status, br#"{"error":"access_denied"}"#).err(),
                    Some("device authorization denied")
                );
                assert_eq!(
                    poll(status, br#"{"error":"expired_token"}"#).err(),
                    Some(EXPIRED)
                );
            }
            assert!(matches!(
                poll(429, br#"{"error":"slow_down","interval":15}"#),
                Ok(Outcome::SlowDown(15))
            ));
            let mixed = br#"{"error":"authorization_pending","access_token":"bad"}"#;
            assert!(poll(200, mixed).is_err());
        }
        assert!(verification(
            Provider::KimiCom,
            "https://auth.kimi.com/device"
        ));
        for url in [
            "https://auth.kimi.ai/device",
            "https://auth.kimi.com.example.org/device",
            "https://auth.kimi.com/device?secret=x",
            "https://user@auth.kimi.com/device",
        ] {
            assert!(!verification(Provider::KimiCom, url));
        }
        let pending = br#"{"error":"authorization_pending"}"#;
        assert!(matches!(
            decode(&app(Provider::Copilot), 200, pending, 0),
            Ok(Outcome::Pending)
        ));
        assert!(decode(&app(Provider::GrokBuild), 200, pending, 0).is_err());
        assert!(matches!(
            decode(&app(Provider::GrokBuild), 400, pending, 0),
            Ok(Outcome::Pending)
        ));
        assert!(
            decode(
                &app(Provider::MuseCode),
                400,
                br#"{"error":"slow_down","interval":9999999}"#,
                0,
            )
            .is_err()
        );
    }
}
