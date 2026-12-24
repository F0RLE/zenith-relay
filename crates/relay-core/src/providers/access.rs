//! Compatibility with explicit installation opt-outs. No method needs a
//! positive switch. These settings never grant consent or supply a client.
use super::{
    connectors::AccountMethod,
    keys::KeyConnector,
    partner::{Access, Application, Provider},
};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

mod grant;
pub use grant::{GrantInfo, RENEW_AHEAD_MS};

/// Local prerequisites, not evidence of a valid grant, model or balance.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    Ready,
    ConfirmationRequired,
    VerificationOnly,
    ClientIdRequired,
    ServiceAccountRequired,
    IssuerSettingsRequired,
    InvalidConfiguration,
    Disabled,
}

pub fn desktop_github_client() -> Result<String, Readiness> {
    let policy = AuthSwitches::desktop().map_err(|_| Readiness::InvalidConfiguration)?;
    if policy.github == Some(false) {
        return Err(Readiness::Disabled);
    }
    let id = match std::env::var("RELAY_GITHUB_OAUTH_CLIENT_ID") {
        Ok(id) => id,
        Err(std::env::VarError::NotPresent) => option_env!("RELAY_BUILTIN_GITHUB_OAUTH_CLIENT_ID")
            .ok_or(Readiness::ClientIdRequired)?
            .to_owned(),
        Err(_) => return Err(Readiness::InvalidConfiguration),
    };
    super::device::Attempt::valid_client_id(&id)
        .then_some(id)
        .ok_or(Readiness::InvalidConfiguration)
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthSwitches {
    pub(super) codex: Option<bool>,
    pub(super) siwc: Option<bool>,
    pub(super) excel_bps: Option<bool>,
    pub github: Option<bool>,
    pub openrouter: Option<bool>,
    pub huggingface: Option<bool>,
    pub vertex: Option<bool>,
    pub kimi_code: Option<bool>,
    pub minimax_plan: Option<bool>,
    claude: Option<bool>,
    antigravity: Option<bool>,
    google_ultra: Option<bool>,
    copilot: Option<bool>,
    kimi_com: Option<bool>,
    kimi_ai: Option<bool>,
    grok_build: Option<bool>,
    muse_code: Option<bool>,
    devin: Option<bool>,
}

impl AuthSwitches {
    pub fn desktop() -> Result<Self, &'static str> {
        static POLICY: LazyLock<Result<AuthSwitches, &'static str>> =
            LazyLock::new(|| match std::env::var("RELAY_AUTH") {
                Err(std::env::VarError::NotPresent) => Ok(AuthSwitches::default()),
                Ok(json) if json.len() <= 4096 => AuthSwitches::parse_desktop(&json),
                _ => Err("invalid RELAY_AUTH"),
            });
        *POLICY
    }

    fn parse_desktop(json: &str) -> Result<Self, &'static str> {
        // Reject null (not an omitted switch) and positional arrays of flags.
        let settings = crate::strict_json::parse(json).map_err(|_| "invalid RELAY_AUTH")?;
        if !settings
            .as_object()
            .is_some_and(|map| map.values().all(serde_json::Value::is_boolean))
        {
            return Err("invalid RELAY_AUTH");
        }
        let parsed: Self = serde_json::from_value(settings).map_err(|_| "invalid RELAY_AUTH")?;
        if parsed.kimi_code.is_some() || parsed.minimax_plan.is_some() {
            return Err("subscription key switches are Hosted only");
        }
        Ok(parsed)
    }

    pub fn account(self, method: impl Into<AccountMethod>) -> bool {
        method.into().enabled(&self)
    }

    pub fn desktop_account(method: impl Into<AccountMethod>) -> bool {
        Self::desktop().is_ok_and(|auth| auth.account(method))
    }

    pub fn desktop_sign_in(connector: KeyConnector) -> bool {
        match connector {
            KeyConnector::Partner(p) => Application::desktop_for_grant(p).is_ok(),
            _ => Self::desktop().is_ok_and(|auth| !auth.excluded(connector)),
        }
    }

    pub fn excluded(self, connector: KeyConnector) -> bool {
        let setting = match connector {
            KeyConnector::Huggingface => self.huggingface,
            KeyConnector::Vertex => self.vertex,
            KeyConnector::Openrouter => self.openrouter,
            KeyConnector::Partner(p) => self.setting(p),
            KeyConnector::KimiCode => self.kimi_code,
            KeyConnector::MinimaxPlan => self.minimax_plan,
            _ => None,
        };
        setting == Some(false)
    }

    pub(super) fn setting(self, provider: Provider) -> Option<bool> {
        match provider {
            Provider::Claude => self.claude,
            Provider::Antigravity => self.antigravity,
            Provider::GoogleUltra => self.google_ultra,
            Provider::Copilot => self.copilot,
            Provider::KimiCom => self.kimi_com,
            Provider::KimiAi => self.kimi_ai,
            Provider::GrokBuild => self.grok_build,
            Provider::MuseCode => self.muse_code,
            Provider::Devin => self.devin,
        }
    }

    /// Resolve backend entries on their own host. In particular an old `true`
    /// is not permission to activate an explicit `off` or `sign_in` entry.
    pub fn configure<'a>(
        self,
        host: Access,
        applications: impl IntoIterator<Item = &'a mut Application>,
    ) -> Result<(), &'static str> {
        if !matches!(host, Access::Desktop | Access::Hosted) {
            return Err("invalid application host");
        }
        let mut seen = std::collections::HashSet::new();
        for app in applications {
            if !seen.insert(app.provider) {
                return Err("duplicate partner authorization");
            }
            if self.setting(app.provider) == Some(false) {
                app.access = Access::Off;
            }
            app.resolve(host)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn desktop_accepts_only_named_boolean_switches() {
        let auth = AuthSwitches::parse_desktop(r#"{"devin":false,"antigravity":true}"#).unwrap();
        assert_eq!(auth.setting(Provider::Devin), Some(false));
        assert_eq!(auth.setting(Provider::Antigravity), Some(true));
        assert_eq!(auth.setting(Provider::Claude), None);
        for value in [
            "[]",
            r#"{"devin":null}"#,
            r#"{"devin":"false"}"#,
            r#"{"devin":true,"devin":false}"#,
            r#"{"devni":true}"#,
            r#"{"kimi_code":true}"#,
            r#"{"minimax_plan":false}"#,
        ] {
            assert!(AuthSwitches::parse_desktop(value).is_err());
        }
    }

    #[test]
    fn legacy_opt_outs_do_not_require_other_providers_or_supply_consent() {
        let auth: AuthSwitches =
            serde_json::from_value(json!({"devin":true,"siwc":false,"claude":false})).unwrap();
        for (method, enabled) in [
            ("siwc", false),
            ("codex", true),
            ("excel_bps", true),
            ("excel", true),
        ] {
            let method = serde_json::from_value::<AccountMethod>(json!(method)).unwrap();
            assert_eq!(auth.account(method), enabled);
        }
        let advertised = auth.account_connectors();
        assert_eq!(advertised.len(), 2);
        assert_eq!(advertised[0].id, "openai.codex");
        assert_eq!(advertised[1].id, "openai.excel_bps");
        auth.configure(Access::Hosted, []).unwrap();
        assert!(serde_json::from_str::<AuthSwitches>(r#"{"devni":true}"#).is_err());
        let mut apps: Vec<Application> = serde_json::from_value(json!([
            {"provider":"devin","redirect_uri":"http://127.0.0.1:18760/callback"},
            {"provider":"claude","access":"desktop"}
        ]))
        .unwrap();
        auth.configure(Access::Desktop, &mut apps).unwrap();
        assert!(apps[0].access == Access::Desktop && apps[1].access == Access::Off);
        apps[0].access = Access::Automatic;
        auth.configure(Access::Hosted, &mut apps).unwrap();
        assert!(apps[0].access == Access::Hosted);
        apps[0].access = Access::Off;
        auth.configure(Access::Desktop, &mut apps).unwrap();
        assert!(apps[0].access == Access::Off);
    }
}
