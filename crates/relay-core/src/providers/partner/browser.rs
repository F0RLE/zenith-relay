use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use url::Url;

pub(super) struct Pending {
    verifier: Zeroizing<String>,
    pub(super) callback: BrowserCallback,
    nonce: String,
}

/// A loopback listener can validate a return without holding the PKCE verifier.
#[derive(Clone)]
pub struct BrowserCallback {
    redirect: String,
    state: Zeroizing<String>,
    google: bool,
}

pub(super) fn valid_redirect(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    raw.len() <= 512
        && url.as_str() == raw
        && !crate::url_has_userinfo(&url)
        && url.query().is_none()
        && url.fragment().is_none()
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        && url.port().is_some_and(|port| port > 1023)
        && url.path().starts_with('/')
        && !url.path().contains('%')
}

impl Pending {
    pub(super) fn start(app: &Application) -> Result<(Self, String)> {
        let nonce = super::super::attempts::nonce;
        let this = Self {
            verifier: Zeroizing::new(nonce()),
            callback: BrowserCallback {
                redirect: match (&app.redirect_uri, app.headless()) {
                    (Some(redirect), false) => redirect.clone(),
                    (None, true) if app.provider == Provider::Devin => String::new(),
                    _ => return Err(DISABLED),
                },
                state: Zeroizing::new(nonce()),
                google: matches!(app.provider, Provider::Antigravity | Provider::GoogleUltra),
            },
            nonce: nonce(),
        };
        let target = match app.provider {
            Provider::Claude => "https://claude.ai/oauth/authorize",
            Provider::Antigravity | Provider::GoogleUltra => {
                "https://accounts.google.com/o/oauth2/v2/auth"
            }
            Provider::Devin => "https://app.devin.ai/auth/cli/continue",
            _ => return Err(DISABLED),
        };
        let mut url = Url::parse(target).map_err(|_| INVALID)?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(this.verifier.as_bytes()));
        let mut query = url.query_pairs_mut();
        if app.provider == Provider::Claude {
            query.append_pair("code", "true");
        }
        if !app.headless() {
            query.append_pair("redirect_uri", &this.callback.redirect);
        }
        query
            .append_pair("state", &this.callback.state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if app.provider == Provider::Devin {
            query.append_pair("prompt", "select_account");
            if app.headless() {
                query.append_pair("cli_pkce_marker", "1");
            }
        } else {
            query
                .append_pair("client_id", &app.client_id)
                .append_pair("response_type", "code")
                .append_pair("scope", app.scope());
        }
        if this.callback.google {
            query.append_pair("nonce", &this.nonce);
            if app.access != Access::SignIn {
                query
                    .append_pair("access_type", "offline")
                    .append_pair("prompt", "consent");
            }
        }
        drop(query);
        Ok((this, url.into()))
    }
}

impl BrowserCallback {
    pub fn redirect_uri(&self) -> &str {
        &self.redirect
    }

    /// A matching denial is terminal; a foreign return must not stop the listener.
    pub fn accepts(&self, raw: &str) -> bool {
        self.code(raw).is_ok()
    }

    fn code(&self, raw: &str) -> Result<Option<Zeroizing<String>>> {
        if raw.len() > 8192 || raw.chars().any(char::is_control) || raw.contains('#') {
            return Err(INVALID);
        }
        let query = if self.redirect.is_empty() {
            // Manual PKCE returns must still prove state. No pasted session
            // credential, foreign URL or bare code is a login.
            raw
        } else {
            let (redirect, query) = raw.split_once('?').ok_or(INVALID)?;
            if redirect != self.redirect {
                return Err(INVALID);
            }
            query
        };
        let mut seen = HashSet::new();
        let mut code = None;
        let mut matched = false;
        let mut denied = false;
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if !seen.insert(key.clone()) {
                return Err(INVALID);
            }
            match key.as_ref() {
                "code"
                    if valid(&value, 4096)
                        && !(self.redirect.is_empty()
                            && (value.starts_with("devin-session-token$")
                                || value.starts_with("eyJ"))) =>
                {
                    code = Some(Zeroizing::new(value.into_owned()))
                }
                "state" if value == self.state.as_str() => matched = true,
                "error" if value == "access_denied" => denied = true,
                "error_description" => {}
                "scope" | "authuser" | "prompt" | "hd" if self.google => {}
                "iss" if self.google && value == "https://accounts.google.com" => {}
                _ => return Err(INVALID),
            }
        }
        if !matched || denied == code.is_some() || (!denied && seen.contains("error_description")) {
            return Err(INVALID);
        }
        Ok(code)
    }
}

impl Pending {
    pub(super) async fn finish(
        self,
        app: &Application,
        http: &reqwest::Client,
        callback: &str,
    ) -> Result<(exchange::Tokens, Option<Zeroizing<String>>)> {
        let code = self
            .callback
            .code(callback)?
            .ok_or("provider authorization declined")?;
        let started = crate::unix_time_ms();
        let redirect = self.callback.redirect_uri();
        let request = match app.provider {
            Provider::Claude => http
                .post(exchange::CLAUDE_TOKEN)
                .headers(client::headers(Provider::Claude))
                .json(
                    &[
                        ("client_id", app.client_id.as_str()),
                        ("redirect_uri", redirect),
                        ("grant_type", "authorization_code"),
                        ("state", self.callback.state.as_str()),
                        ("code", code.as_str()),
                        ("code_verifier", &self.verifier),
                    ]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            Provider::Devin => http.post("https://api.devin.ai/auth/cli/token").json(
                &serde_json::json!({"code":code.as_str(), "code_verifier":self.verifier.as_str()}),
            ),
            Provider::Antigravity | Provider::GoogleUltra => {
                let proof = (app.provider == Provider::GoogleUltra)
                    .then(google::key)
                    .transpose()?;
                let form = [
                    ("grant_type", "authorization_code"),
                    ("redirect_uri", redirect),
                    ("code", code.as_str()),
                    ("code_verifier", self.verifier.as_str()),
                ];
                let result = google::exchange(
                    app,
                    http,
                    &form,
                    proof.as_deref().map(String::as_str),
                    Some(&self.nonce),
                )
                .await
                .map_err(|error| match error {
                    RenewalError::NotSent => UNAVAILABLE,
                    _ => INVALID,
                })?;
                return Ok((result, proof));
            }
            _ => return Err(INVALID),
        };
        let body = exchange::send(http, request).await?;
        Ok((exchange::tokens(app, &body, started, false)?, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authorize(provider: Provider, access: Access) -> url::Url {
        let app = Application {
            provider,
            access,
            client_id: "fixture".into(),
            redirect_uri: Some("http://127.0.0.1:18760/callback".into()),
            extra_usage_disabled: true,
            verify_account: Some(false),
            login_mode: LoginMode::Standard,
        };
        let (_, url) = Pending::start(&app).unwrap();
        url::Url::parse(&url).unwrap()
    }

    fn param(url: &url::Url, name: &str) -> Option<String> {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    #[test]
    fn authorize_urls_match_the_public_client_contract() {
        let claude = authorize(Provider::Claude, Access::Desktop);
        assert_eq!(param(&claude, "code").as_deref(), Some("true"));
        assert_eq!(
            param(&claude, "scope").as_deref(),
            Some("user:profile user:inference")
        );
        assert_eq!(param(&claude, "client_id").as_deref(), Some("fixture"));
        assert_eq!(param(&claude, "response_type").as_deref(), Some("code"));
        assert_eq!(
            param(&claude, "code_challenge_method").as_deref(),
            Some("S256")
        );

        let antigravity = authorize(Provider::Antigravity, Access::Desktop);
        let scope = param(&antigravity, "scope").unwrap();
        for required in [
            "openid",
            "https://www.googleapis.com/auth/cloud-platform",
            "https://www.googleapis.com/auth/userinfo.email",
            "https://www.googleapis.com/auth/userinfo.profile",
            "https://www.googleapis.com/auth/aicode",
            "https://www.googleapis.com/auth/cclog",
            "https://www.googleapis.com/auth/experimentsandconfigs",
        ] {
            assert!(scope.split(' ').any(|item| item == required), "{required}");
        }
        assert_eq!(
            param(&antigravity, "access_type").as_deref(),
            Some("offline")
        );
        assert_eq!(param(&antigravity, "prompt").as_deref(), Some("consent"));
        assert!(!antigravity.as_str().contains("dpop:"));
        assert!(param(&antigravity, "nonce").is_some());

        let ultra = authorize(Provider::GoogleUltra, Access::Desktop);
        assert_eq!(
            param(&ultra, "scope").as_deref(),
            Some(
                "openid email profile https://www.googleapis.com/auth/generative-language.peruserquota"
            )
        );
        assert_eq!(param(&ultra, "access_type").as_deref(), Some("offline"));
        assert_eq!(param(&ultra, "prompt").as_deref(), Some("consent"));

        for provider in [Provider::Antigravity, Provider::GoogleUltra] {
            let verify = authorize(provider, Access::SignIn);
            assert_eq!(param(&verify, "scope").as_deref(), Some("openid"));
            assert!(param(&verify, "access_type").is_none());
            assert!(param(&verify, "prompt").is_none());
        }
    }

    #[test]
    fn google_callback_rejects_duplicate_and_foreign_issuer_fields() {
        let redirect = "http://127.0.0.1:18513/callback";
        let app = Application {
            provider: Provider::Antigravity,
            access: Access::SignIn,
            client_id: "fixture".into(),
            redirect_uri: Some(redirect.into()),
            extra_usage_disabled: false,
            verify_account: None,
            login_mode: LoginMode::Standard,
        };
        let (pending, _) = Pending::start(&app).unwrap();
        let url = format!(
            "{redirect}?code=test&state={}&scope=openid",
            pending.callback.state.as_str()
        );
        assert!(pending.callback.accepts(&url));
        for suffix in [
            "&sc%6fpe=email",
            "&iss=other",
            "&state=again",
            "&code=again",
        ] {
            assert!(!pending.callback.accepts(&format!("{url}{suffix}")));
        }
        let denied = url.replace("code=test", "error=access_denied");
        assert!(pending.callback.accepts(&denied));
        assert!(!pending.callback.accepts(&format!("{denied}&code=test")));
        let misleading = format!("{url}&error_description=test");
        assert!(!pending.callback.accepts(&misleading));
    }
}
