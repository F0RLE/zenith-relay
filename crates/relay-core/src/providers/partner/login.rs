use super::*;
use std::time::{Duration, Instant};

/// Stable public reasons. A failed exchange consumes the attempt, including
/// an unavailable result; never retry an authorization code automatically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorizationFailure {
    SettingsRequired,
    InvalidConfiguration,
    Disabled,
    Expired,
    Denied,
    ProjectRequired,
    Ineligible,
    Unavailable,
    Failed,
}

impl AuthorizationFailure {
    pub fn classify(error: &str) -> Self {
        match error {
            SETTINGS_REQUIRED | "provider OAuth client ID required" => Self::SettingsRequired,
            "invalid provider OAuth configuration" | "duplicate partner authorization" => {
                Self::InvalidConfiguration
            }
            DISABLED => Self::Disabled,
            EXPIRED | "device authorization expired or cancelled" => Self::Expired,
            "device authorization denied" | "provider authorization declined" => Self::Denied,
            PROJECT_REQUIRED => Self::ProjectRequired,
            INELIGIBLE => Self::Ineligible,
            UNAVAILABLE => Self::Unavailable,
            _ => Self::Failed,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::SettingsRequired => "provider_settings_required",
            Self::InvalidConfiguration => "provider_invalid_configuration",
            Self::Disabled => "provider_disabled",
            Self::Expired => "provider_authorization_expired",
            Self::Denied => "provider_authorization_denied",
            Self::ProjectRequired => "provider_project_required",
            Self::Ineligible => "provider_ineligible",
            Self::Unavailable => "provider_authorization_unavailable",
            Self::Failed => "provider_authorization_failed",
        }
    }
}

enum Flow {
    Device(Box<device::partner::SignIn>),
    Browser(browser::Pending),
}

#[derive(Serialize)]
#[serde(
    tag = "flow",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Challenge {
    Device {
        #[serde(flatten)]
        challenge: device::Challenge,
    },
    Browser {
        attempt_id: String,
        authorization_url: String,
        expires_in_seconds: u64,
    },
    Headless {
        attempt_id: String,
        authorization_url: String,
        expires_in_seconds: u64,
    },
}

pub enum Progress {
    Wait(u64),
    Verified,
    Authorized(Box<StoredGrant>),
}

pub struct Login {
    id: String,
    deadline: Instant,
    source: String,
    application: Application,
    flow: Option<Flow>,
}

pub fn http_client(proxy: Option<&str>) -> Result<reqwest::Client> {
    device::client(proxy)
}

impl Login {
    pub async fn start(
        app: Application,
        host: Access,
        source: &str,
        http: &reqwest::Client,
    ) -> Result<(Self, Challenge)> {
        app.descriptor(host).ok_or(DISABLED)?;
        app.preflight().map_err(|_| super::SETTINGS_REQUIRED)?;
        if !valid(source, 256) {
            return Err(INVALID);
        }
        let (id, deadline, flow, challenge) = if app.provider.browser() {
            let (pending, url) = browser::Pending::start(&app)?;
            let id = super::super::attempts::nonce();
            let lifetime = Duration::from_secs(600);
            let challenge = if app.headless() {
                Challenge::Headless {
                    attempt_id: id.clone(),
                    authorization_url: url,
                    expires_in_seconds: lifetime.as_secs(),
                }
            } else {
                Challenge::Browser {
                    attempt_id: id.clone(),
                    authorization_url: url,
                    expires_in_seconds: lifetime.as_secs(),
                }
            };
            (
                id,
                Instant::now() + lifetime,
                Flow::Browser(pending),
                challenge,
            )
        } else {
            let (pending, challenge) =
                device::partner::SignIn::start_for_account(&app, http, source).await?;
            // The public countdown already excludes discovery and network time.
            (
                challenge.attempt_id.clone(),
                pending.deadline(),
                Flow::Device(Box::new(pending)),
                Challenge::Device { challenge },
            )
        };
        Ok((
            Self {
                id,
                deadline,
                source: source.into(),
                application: app,
                flow: Some(flow),
            },
            challenge,
        ))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn application(&self) -> &Application {
        &self.application
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn active(&self, id: &str) -> bool {
        self.id == id && Instant::now() < self.deadline
    }

    pub fn browser_callback(&self) -> Option<(BrowserCallback, Instant)> {
        match self.flow.as_ref()? {
            Flow::Browser(flow) if !self.application.headless() => {
                Some((flow.callback.clone(), self.deadline))
            }
            _ => None,
        }
    }

    pub async fn advance(
        &mut self,
        id: &str,
        app: &Application,
        callback: Option<&str>,
        http: &reqwest::Client,
    ) -> Result<Progress> {
        if !self.active(id) || app != &self.application {
            return Err(EXPIRED);
        }
        let (tokens, proof) = match self.flow.take().ok_or(EXPIRED)? {
            Flow::Browser(browser) => browser.finish(app, http, callback.ok_or(INVALID)?).await?,
            Flow::Device(mut device) if callback.is_none() => {
                match device.advance(app, id, http).await? {
                    Ok(tokens) => (tokens, None),
                    Err(wait) => {
                        self.flow = Some(Flow::Device(device));
                        return Ok(Progress::Wait(wait));
                    }
                }
            }
            _ => return Err(INVALID),
        };
        if !self.active(id) {
            return Err(EXPIRED);
        }
        let grant = exchange::complete(app, http, &self.source, tokens, proof).await?;
        if !self.active(id) {
            return Err(EXPIRED);
        }
        Ok(match grant {
            Some(grant) => Progress::Authorized(Box::new(grant)),
            None => Progress::Verified,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_do_not_echo_provider_responses() {
        for (reason, code) in [
            (PROJECT_REQUIRED, "provider_project_required"),
            (INELIGIBLE, "provider_ineligible"),
            (SETTINGS_REQUIRED, "provider_settings_required"),
            (
                "device authorization denied",
                "provider_authorization_denied",
            ),
            (
                "provider authorization declined",
                "provider_authorization_denied",
            ),
            ("untrusted detail", "provider_authorization_failed"),
        ] {
            assert_eq!(AuthorizationFailure::classify(reason).code(), code);
        }
    }

    #[tokio::test]
    async fn expired_or_mismatched_browser_attempts_never_exchange_a_code() -> Result<()> {
        let (http, peer) = crate::providers::auth_fixture::peer(Vec::new()).await;
        for provider in Provider::ALL.into_iter().filter(|p| p.browser()) {
            for host in [Access::Desktop, Access::Hosted] {
                let app = Application {
                    provider,
                    access: host,
                    client_id: if provider == Provider::Devin {
                        String::new()
                    } else {
                        "fixture-app".into()
                    },
                    redirect_uri: Some("http://127.0.0.1:18760/callback".into()),
                    extra_usage_disabled: true,
                    verify_account: None,
                    login_mode: LoginMode::Standard,
                };
                let started = Login::start(app.clone(), host, "fixture", &http).await;
                if provider == Provider::GoogleUltra && app.preflight().is_err() {
                    assert_eq!(started.err(), Some(SETTINGS_REQUIRED));
                    continue;
                }
                let (mut pending, challenge) = started?;
                let Challenge::Browser {
                    attempt_id,
                    authorization_url,
                    ..
                } = challenge
                else {
                    return Err("browser login expected");
                };
                let url = url::Url::parse(&authorization_url).unwrap();
                let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
                let callback = format!("http://127.0.0.1:18760/callback?code=one&state={state}");
                let mut disabled = app.clone();
                disabled.access = Access::Off;
                for (id, registration) in [("wrong", &app), (attempt_id.as_str(), &disabled)] {
                    let result = pending
                        .advance(id, registration, Some(&callback), &http)
                        .await;
                    assert_eq!(result.err(), Some(EXPIRED));
                }
                pending.deadline = Instant::now();
                let expired = pending.advance(&attempt_id, &app, Some(&callback), &http);
                assert_eq!(expired.await.err(), Some(EXPIRED));
                assert!(!pending.active(&attempt_id));
            }
        }
        assert!(peer.await.unwrap().is_empty());
        Ok(())
    }
}
