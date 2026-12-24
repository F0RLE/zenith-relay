use super::*;
use crate::providers::access::{AuthSwitches, Readiness};
use std::collections::HashSet;

pub(super) fn automatic() -> Access {
    Access::Automatic
}

impl Provider {
    fn registration(self) -> (&'static str, Option<&'static str>, &'static str) {
        // Public identifiers only: building and runtime overrides select a
        // Relay registration, otherwise the official shipped public client is
        // used. A malformed runtime override must fail closed, never select a
        // different registration.
        macro_rules! client {
            ($provider:literal, $default:literal) => {
                (
                    concat!("RELAY_", $provider, "_OAUTH_CLIENT_ID"),
                    option_env!(concat!("RELAY_BUILTIN_", $provider, "_OAUTH_CLIENT_ID")),
                    $default,
                )
            };
        }
        match self {
            Self::Claude => client!("CLAUDE", "9d1c250a-e61b-44d9-88ed-5944d1962f5e"),
            Self::Antigravity => client!(
                "ANTIGRAVITY",
                "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com"
            ),
            // OpenCode's allowlisted Google AI Ultra desktop client. Its
            // public installed-app secret and opencode/<version> attribution
            // are pinned with the other official-client defaults.
            Self::GoogleUltra => client!(
                "GOOGLE_ULTRA",
                "680186431664-n77kagmc2shlutibutg718vdv027dpl1.apps.googleusercontent.com"
            ),
            Self::Copilot => client!("COPILOT", "Iv1.b507a08c87ecfe98"),
            Self::KimiCom => client!("KIMI_COM", "17e5f671-d194-4dfb-9706-5516cb48c098"),
            Self::KimiAi => client!("KIMI_AI", "17e5f671-d194-4dfb-9706-5516cb48c098"),
            Self::GrokBuild => client!("GROK_BUILD", "b1a00492-073a-47ea-816f-4c329264a828"),
            Self::MuseCode => client!("MUSE_CODE", "1031625952748946"),
            Self::Devin => ("", None, ""),
        }
    }

    fn client_id(self) -> std::result::Result<String, Readiness> {
        if self == Self::Devin {
            return Ok(String::new());
        }
        let (variable, builtin, official) = self.registration();
        let kimi = matches!(self, Self::KimiAi | Self::KimiCom);
        let shared = kimi.then_some((
            "RELAY_KIMI_OAUTH_CLIENT_ID",
            option_env!("RELAY_BUILTIN_KIMI_OAUTH_CLIENT_ID"),
        ));
        let runtime = std::env::var_os(variable)
            .or_else(|| shared.and_then(|(name, _)| std::env::var_os(name)));
        if let Some(id) = runtime {
            return id
                .into_string()
                .map_err(|_| Readiness::InvalidConfiguration);
        }
        builtin
            .or_else(|| shared.and_then(|(_, id)| id))
            .map(str::to_owned)
            .or_else(|| (!official.is_empty()).then(|| official.to_owned()))
            .ok_or(Readiness::ClientIdRequired)
    }
}

impl Application {
    pub(super) fn pinned_client(&self) -> bool {
        self.provider != Provider::Devin && self.client_id == self.provider.registration().2
    }

    fn default_callback(&self) -> &'static str {
        match self.provider {
            Provider::Claude => "http://localhost:54545/callback",
            Provider::Antigravity => "http://localhost:51121/oauth-callback",
            Provider::GoogleUltra => "http://127.0.0.1:8787/oauth2callback",
            _ => "http://127.0.0.1:53218/callback",
        }
    }

    pub(super) fn compatible_callback(&self, redirect: &str) -> bool {
        browser::valid_redirect(redirect)
            && (!self.pinned_client() || redirect == self.default_callback())
    }

    // No credential is copied into the registration or the public catalog.
    pub(super) fn preflight(&self) -> std::result::Result<(), Readiness> {
        if self.access == Access::Off {
            return Ok(());
        }
        let secret = self.secret().map_err(|_| Readiness::InvalidConfiguration)?;
        if self.provider == Provider::GoogleUltra {
            client::ultra_version()?.ok_or(Readiness::IssuerSettingsRequired)?;
        }
        if secret.is_none()
            && (self.provider == Provider::GoogleUltra
                || (self.provider == Provider::Antigravity && self.pinned_client()))
        {
            return Err(Readiness::IssuerSettingsRequired);
        }
        Ok(())
    }

    pub(in crate::providers) fn resolve(&mut self, host: Access) -> Result<()> {
        self.resolve_settings(host).map_err(|reason| match reason {
            Readiness::ClientIdRequired | Readiness::IssuerSettingsRequired => SETTINGS_REQUIRED,
            _ => DISABLED,
        })
    }

    fn resolve_settings(&mut self, host: Access) -> std::result::Result<(), Readiness> {
        if self.access != Access::Off && self.client_id.is_empty() {
            self.client_id = self.provider.client_id()?;
        }
        if self.access == Access::Automatic {
            self.access = host;
        }
        if self.provider.browser() && !self.headless() && self.redirect_uri.is_none() {
            self.redirect_uri = Some(self.default_callback().into());
        }
        self.validate(host)
            .map_err(|_| Readiness::InvalidConfiguration)?;
        self.preflight()
    }

    pub fn desktop_list() -> Result<Vec<Self>> {
        let setup = DesktopApplications::load()?;
        Ok(Provider::ALL
            .into_iter()
            .filter_map(|p| setup.application(p, false).ok())
            .collect())
    }

    /// Only the built-in Desktop flow accepts a per-login spending declaration.
    /// Explicit backend entries remain authoritative, even when verification-only.
    pub fn desktop_login(provider: Provider, extra_usage_disabled: bool) -> Result<Self> {
        DesktopApplications::load()?
            .application(provider, extra_usage_disabled)
            .map_err(|state| match state {
                Readiness::ClientIdRequired => "provider OAuth client ID required",
                Readiness::IssuerSettingsRequired => SETTINGS_REQUIRED,
                Readiness::InvalidConfiguration => "invalid provider OAuth configuration",
                _ => DISABLED,
            })
    }

    pub fn desktop(provider: Provider) -> Result<Self> {
        Self::desktop_login(provider, false)
    }

    /// A protected Desktop grant already carries the inference audience.
    /// Callers still check the source's spending declaration and `issued_to`.
    pub fn desktop_for_grant(provider: Provider) -> Result<Self> {
        let app = Self::desktop_login(provider, true)?;
        (app.access == Access::Desktop)
            .then_some(app)
            .ok_or(DISABLED)
    }
}

pub(in crate::providers) struct DesktopApplications {
    policy: AuthSwitches,
    overrides: Vec<Application>,
}

impl DesktopApplications {
    pub(in crate::providers) fn load() -> Result<Self> {
        let json = std::env::var_os("RELAY_PARTNER_OAUTH").unwrap_or_else(|| "[]".into());
        Self::parse(AuthSwitches::desktop()?, json.to_str().ok_or(DISABLED)?)
    }

    fn parse(policy: AuthSwitches, json: &str) -> Result<Self> {
        if json.len() > 16384 {
            return Err(DISABLED);
        }
        let overrides: Vec<Application> = serde_json::from_str(json).map_err(|_| DISABLED)?;
        let mut seen = HashSet::new();
        if overrides.iter().any(|app| !seen.insert(app.provider)) {
            return Err("duplicate partner authorization");
        }
        Ok(Self { policy, overrides })
    }

    pub(in crate::providers) fn readiness(&self, provider: Provider) -> Readiness {
        match self.application(provider, false) {
            Err(reason) => reason,
            Ok(app) if app.access == Access::Desktop => Readiness::Ready,
            Ok(_) if self.overrides.iter().any(|app| app.provider == provider) => {
                Readiness::VerificationOnly
            }
            Ok(_) => Readiness::ConfirmationRequired,
        }
    }

    fn application(
        &self,
        provider: Provider,
        confirmed: bool,
    ) -> std::result::Result<Application, Readiness> {
        if self.policy.setting(provider) == Some(false) {
            return Err(Readiness::Disabled);
        }
        let mut app = match self.overrides.iter().find(|app| app.provider == provider) {
            Some(app) if app.access == Access::Off => return Err(Readiness::Disabled),
            Some(app) => app.clone(),
            None => Application {
                provider,
                access: Access::Automatic,
                client_id: String::new(),
                redirect_uri: None,
                extra_usage_disabled: confirmed,
                verify_account: None,
                login_mode: LoginMode::Standard,
            },
        };
        app.resolve_settings(Access::Desktop)?;
        Ok(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_public_registrations_and_browser_bindings_are_explicit() {
        for p in Provider::ALL {
            let id = p.registration().2;
            assert_eq!(
                device::Attempt::valid_client_id(id),
                p != Provider::Devin,
                "{p:?}"
            );
            if !p.browser() || p == Provider::Devin {
                continue;
            }
            let app: Application = serde_json::from_value(serde_json::json!({
                "provider":p, "client_id":id
            }))
            .unwrap();
            assert!(app.compatible_callback(app.default_callback()));
            for wrong in [
                "http://127.0.0.1:53218/callback",
                "http://localhost:54545/other",
                "http://localhost.example:54545/callback",
                "http://[::1]:8787/oauth2callback",
            ] {
                assert!(!app.compatible_callback(wrong));
            }
        }
    }

    #[test]
    fn built_in_browser_login_needs_neither_switch_nor_application() {
        let setup = DesktopApplications::parse(AuthSwitches::default(), "[]").unwrap();
        assert_eq!(setup.readiness(Provider::Devin), Readiness::Ready);
        for confirmed in [false, true] {
            let app = setup.application(Provider::Devin, confirmed).unwrap();
            assert_eq!(app.access, Access::Desktop);
            assert!(app.client_id.is_empty());
            assert!(browser::valid_redirect(
                app.redirect_uri.as_deref().unwrap()
            ));
        }
    }

    #[test]
    fn one_bad_application_cannot_disable_other_logins_or_gain_inference() {
        let setup = DesktopApplications::parse(
            AuthSwitches::default(),
            r#"[{"provider":"claude","client_id":"fixture","access":"hosted"},
                {"provider":"kimi_ai","client_id":"fixture","access":"sign_in"},
                {"provider":"kimi_com","client_id":"fixture","extra_usage_disabled":true},
                {"provider":"devin","access":"off"}]"#,
        )
        .unwrap();
        assert_eq!(
            setup.readiness(Provider::Claude),
            Readiness::InvalidConfiguration
        );
        assert_eq!(
            setup.readiness(Provider::KimiAi),
            Readiness::VerificationOnly
        );
        assert!(setup.application(Provider::KimiAi, true).unwrap().access == Access::SignIn);
        assert_eq!(setup.readiness(Provider::KimiCom), Readiness::Ready);
        assert_eq!(setup.readiness(Provider::Devin), Readiness::Disabled);
        for json in [
            r#"[{"provider":"devin"},{"provider":"devin"}]"#,
            r#"[{"provider":"devin","token_url":"https://example.org"}]"#,
            r#"[{"provider":"devin","access":"automatic"}]"#,
        ] {
            assert!(DesktopApplications::parse(AuthSwitches::default(), json).is_err());
        }
    }
}
