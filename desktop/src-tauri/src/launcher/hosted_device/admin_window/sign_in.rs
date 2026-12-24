use serde::Deserialize;
use url::{Origin, Url};
use uuid::Uuid;
use zenith_relay_core::{
    providers::chatgpt::connector::oauth::{OAuthClientKind, validate_authorization_url},
    url_has_userinfo,
};

const MAX_URL_BYTES: usize = 8192;
const MAX_LIFETIME_MS: u64 = 15 * 60 * 1000;

pub(super) fn local_workspace(origin: &Origin) -> bool {
    matches!(origin, Origin::Tuple(scheme, url::Host::Domain(host), _)
        if scheme == "https" && host == "localhost")
}

pub(super) fn connections_document(origin: &Origin, source: &str) -> bool {
    local_workspace(origin) && provider_document(origin, source)
}

pub(super) fn provider_document(origin: &Origin, source: &str) -> bool {
    matches!(origin, Origin::Tuple(scheme, ..) if scheme == "https")
        && Url::parse(source).is_ok_and(|url| {
            url.origin() == *origin && url.path() == "/admin/connections" && !url_has_userinfo(&url)
        })
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SignInSlot {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum SignInCommand {
    #[serde(rename = "account-sign-in-open")]
    Open {
        id: Uuid,
        method: OAuthClientKind,
        url: String,
        expires_at: u64,
        bounds: SignInSlot,
    },
    #[serde(rename = "account-sign-in-place")]
    Place {
        id: Uuid,
        bounds: Option<SignInSlot>,
    },
    #[serde(rename = "account-sign-in-focus")]
    Focus { id: Uuid },
    #[serde(rename = "account-sign-in-close")]
    Close { id: Uuid },
}

impl SignInCommand {
    pub(super) fn read(origin: &Origin, source: &str, json: &str) -> Option<Self> {
        if !local_workspace(origin) {
            return None;
        }
        Self::read_approved(origin, source, json)
    }

    pub(super) fn read_approved(origin: &Origin, source: &str, json: &str) -> Option<Self> {
        if json.len() > MAX_URL_BYTES + 1024 || !provider_document(origin, source) {
            return None;
        }
        serde_json::from_str(json).ok()
    }
}

pub(super) struct Authorization {
    pub(super) url: Url,
    redirect: Url,
    state: String,
    expires_at: u64,
}

impl Authorization {
    pub(super) fn parse(
        kind: OAuthClientKind,
        url: &str,
        expires_at: u64,
        now: u64,
    ) -> Option<Self> {
        if url.len() > MAX_URL_BYTES || expires_at <= now || expires_at - now > MAX_LIFETIME_MS {
            return None;
        }
        let parsed = Url::parse(url).ok()?;
        let query = |name: &str| {
            parsed
                .query_pairs()
                .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
        };
        let redirect = query("redirect_uri")?;
        let state = query("state")?;
        let url = validate_authorization_url(kind, url, &redirect).ok()?;
        let redirect = Url::parse(&redirect).ok()?;
        Some(Self {
            url,
            redirect,
            state,
            expires_at,
        })
    }

    pub(super) fn is_redirect(&self, url: &Url) -> bool {
        url.origin() == self.redirect.origin() && url.path() == self.redirect.path()
    }

    pub(super) fn matching_callback(&self, url: &Url, now: u64) -> bool {
        if now >= self.expires_at
            || url.as_str().len() > MAX_URL_BYTES
            || !self.is_redirect(url)
            || url_has_userinfo(url)
            || url.fragment().is_some()
        {
            return false;
        }
        // The server still owns full callback validation, PKCE and the claim.
        let mut states = url
            .query_pairs()
            .filter_map(|(key, value)| (key == "state").then_some(value));
        states.next().as_deref() == Some(self.state.as_str()) && states.next().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenith_relay_core::providers::chatgpt::connector::oauth::CodexOAuthClient;

    #[test]
    fn remote_sign_in_requires_the_approved_path_and_exact_connections_document() {
        let origin = Url::parse("https://localhost:14742").unwrap().origin();
        let id = Uuid::new_v4();
        let message = format!(r#"{{"kind":"account-sign-in-place","id":"{id}","bounds":null}}"#);
        let accepted = SignInCommand::read(
            &origin,
            "https://localhost:14742/admin/connections?tab=accounts",
            &message,
        );
        assert!(
            matches!(accepted, Some(SignInCommand::Place { id: actual, bounds: None }) if actual == id)
        );
        for source in [
            "https://localhost:14742/admin/login",
            "https://localhost:14742/admin/profile",
            "https://localhost:14742/admin/connections-elsewhere",
            "https://localhost:14743/admin/connections",
            "https://auth.openai.com/admin/connections",
        ] {
            assert!(
                SignInCommand::read(&origin, source, &message).is_none(),
                "{source}"
            );
        }
        let foreign = Url::parse("https://example.test/admin/connections").unwrap();
        assert!(SignInCommand::read(&foreign.origin(), foreign.as_str(), &message).is_none());
        assert!(
            SignInCommand::read_approved(&foreign.origin(), foreign.as_str(), &message).is_some()
        );
        assert!(SignInCommand::read_approved(&origin, foreign.as_str(), &message).is_none());
        let http = Url::parse("http://localhost:14742/admin/connections").unwrap();
        assert!(SignInCommand::read_approved(&http.origin(), http.as_str(), &message).is_none());
        let source = "https://localhost:14742/admin/connections";
        assert!(
            SignInCommand::read(
                &origin,
                source,
                &message.replace("\"bounds\":null", "\"unexpected\":true")
            )
            .is_none()
        );
    }

    #[test]
    fn only_the_existing_clients_and_the_exact_unexpired_redirect_are_accepted() {
        for (kind, port) in [
            (OAuthClientKind::Codex, 1455),
            (OAuthClientKind::Siwc, 42551),
            (OAuthClientKind::ExcelBps, 0),
        ] {
            let mut client = CodexOAuthClient::new_with_proxy_for_kind(kind, None).unwrap();
            if kind == OAuthClientKind::Siwc {
                client = client
                    .with_siwc_registration("urn:uuid:synthetic-host".into(), None)
                    .unwrap();
            }
            let start = client.begin(port, 100).unwrap();
            let raw = start.authorization_url().as_str();
            let authorization = Authorization::parse(kind, raw, 1100, 100).unwrap();
            let mut callback = authorization.redirect.clone();
            callback
                .query_pairs_mut()
                .append_pair("code", "synthetic")
                .append_pair("state", &authorization.state);
            assert!(authorization.matching_callback(&callback, 100));
            assert!(!authorization.matching_callback(&callback, 1100));
            assert!(Authorization::parse(kind, raw, 100, 100).is_none());
            assert!(Authorization::parse(kind, raw, 101 + MAX_LIFETIME_MS, 100).is_none());
            let mut other = callback.clone();
            other.set_path("/other");
            assert!(!authorization.matching_callback(&other, 100));
            callback
                .query_pairs_mut()
                .append_pair("state", &authorization.state);
            assert!(!authorization.matching_callback(&callback, 100));
            assert!(
                Authorization::parse(
                    kind,
                    &format!("{raw}&redirect_uri=https://example.test"),
                    1100,
                    100
                )
                .is_none()
            );
            assert!(
                Authorization::parse(
                    kind,
                    &raw.replace("auth.openai.com", "example.test"),
                    1100,
                    100
                )
                .is_none()
            );
        }
    }
}
