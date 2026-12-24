use serde::{Deserialize, Serialize};
use tauri::WebviewWindow;
use url::{Host, Origin, Url};
use uuid::Uuid;

mod embedded;
#[cfg(any(windows, test))]
mod sign_in;

pub(super) const UNAVAILABLE: &str = "hosted_admin_window_unavailable";

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AdminAppearance {
    theme: Option<Theme>,
    locale: Option<String>,
    sidebar_collapsed: Option<bool>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    Light,
    Dark,
}

#[derive(Clone, Serialize)]
pub(crate) struct AdminView {
    id: Uuid,
    origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_move: Option<bool>,
}

pub(super) async fn move_peer(
    parent: &WebviewWindow,
) -> Result<super::account_move::Peer, &'static str> {
    #[cfg(windows)]
    {
        embedded::move_peer(parent).await
    }
    #[cfg(not(windows))]
    {
        let _ = parent;
        Err(zenith_relay_core::accounts::handoff::UNAVAILABLE)
    }
}

pub(super) fn notify_account_move(parent: &WebviewWindow) {
    #[cfg(windows)]
    embedded::notify_account_move(parent);
    #[cfg(not(windows))]
    let _ = parent;
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum AdminSection {
    Overview,
    Connections,
    Pools,
    Usage,
    Notifications,
    PaymentMethods,
    Referrals,
    Profile,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum AdminState {
    Guest {},
    Prompting {},
    SignIn {},
    Code {},
    Cancelled {},
    Rejected {},
    Unsupported {},
    Unavailable {},
    Workspace {
        section: Option<AdminSection>,
        sections: Vec<AdminSection>,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PaneBounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

pub(super) use embedded::{close, navigate, open, place, set_appearance};
pub(crate) use embedded::{discard, is_open, resize};

// Older Hosted builds still advertise Economics. Accept that retired entry
// only on input, never as a Desktop navigation destination.
fn legacy_workspace(json: &str) -> Option<AdminState> {
    let mut state: serde_json::Value = serde_json::from_str(json).ok()?;
    if state.get("kind")? != "workspace" {
        return None;
    }
    let pages = state.get_mut("sections")?.as_array_mut()?;
    let retired = pages.iter().position(|page| page == "economics")?;
    pages.remove(retired);
    if state.get("section").is_some_and(|page| page == "economics") {
        state["section"] = serde_json::Value::Null;
    }
    serde_json::from_value(state).ok()
}

fn owner_state(origin: &Origin, source: &str, json: &str) -> Option<AdminState> {
    if json.len() > 1024 {
        return None;
    }
    let source = Url::parse(source).ok()?;
    if source.origin() != *origin || !navigation_allowed(origin, &source) {
        return None;
    }
    let state = serde_json::from_str(json)
        .ok()
        .or_else(|| legacy_workspace(json))?;
    match &state {
        AdminState::Workspace { section, sections }
            if source.path().starts_with("/admin/")
                && source.path() != "/admin/login"
                // The closed AdminSection enum and uniqueness bound the list.
                && sections.iter().enumerate().all(|(i, page)| !sections[..i].contains(page))
                && section.is_none_or(|page| sections.contains(&page)) =>
        {
            Some(state)
        }
        AdminState::Unavailable {} if source.path().starts_with("/admin/") => Some(state),
        AdminState::Guest {}
        | AdminState::Code {}
        | AdminState::Cancelled {}
        | AdminState::Rejected {}
        | AdminState::Unsupported {}
            if source.path() == "/admin/login" =>
        {
            Some(state)
        }
        _ => None,
    }
}

fn navigation_allowed(origin: &Origin, url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if matches!(url.scheme(), "http" | "https") && url.origin() == *origin {
        return true;
    }
    // Owner identity providers may redirect back in the same window. Do not
    // navigate to local app origins or another loopback service as a redirect.
    url.scheme() == "https"
        && match url.host() {
            Some(Host::Domain(host)) => {
                let host = host.trim_end_matches('.');
                host != "localhost" && !host.ends_with(".localhost")
            }
            Some(Host::Ipv4(ip)) => !ip.is_loopback(),
            Some(Host::Ipv6(ip)) => {
                !ip.is_loopback() && !ip.to_ipv4().is_some_and(|ip| ip.is_loopback())
            }
            None => false,
        }
}

#[cfg(any(windows, test))]
fn popup_allowed(origin: &Origin, url: &Url) -> bool {
    url.as_str() == "about:blank" || navigation_allowed(origin, url)
}

#[cfg(any(windows, test))]
fn account_authorization_popup(url: &Url) -> bool {
    use zenith_relay_core::providers::chatgpt::connector::oauth::CODEX_OAUTH_ISSUER;

    url.origin().ascii_serialization() == CODEX_OAUTH_ISSUER
        && matches!(url.path(), "/oauth/authorize" | "/api/accounts/authorize")
        && !zenith_relay_core::url_has_userinfo(url)
        && url.query().is_some()
        && url.fragment().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn hosted_navigation_uses_web_urls_and_excludes_other_loopback_services() {
        let origin = url("https://localhost:14742").origin();
        for allowed in [
            "https://localhost:14742/admin/login",
            "https://localhost:14742/admin/pool",
            "https://accounts.example.test/oauth?code=synthetic",
        ] {
            assert!(navigation_allowed(&origin, &url(allowed)));
        }
        for denied in [
            "https://localhost:14743/",
            "http://localhost:14742/",
            "https://localhost./",
            "https://[::ffff:127.0.0.1]/",
            "https://tauri.localhost/",
            "https://operator@accounts.example.test/",
            "http://accounts.example.test/",
            "file:///C:/test.txt",
            "tauri://localhost",
            "javascript:void(0)",
            "about:blank",
        ] {
            assert!(!navigation_allowed(&origin, &url(denied)), "{denied}");
        }
        let external = url("https://accounts.example.test/oauth?code=synthetic");
        assert!(popup_allowed(&origin, &url("about:blank")));
        assert!(popup_allowed(&origin, &external));
        assert!(!popup_allowed(&origin, &url("file:///C:/test.txt")));
    }

    #[test]
    fn only_provider_authorization_links_open_in_the_account_browser() {
        for allowed in [
            "https://auth.openai.com/oauth/authorize?state=fixture",
            "https://auth.openai.com/api/accounts/authorize?state=fixture",
        ] {
            assert!(account_authorization_popup(&url(allowed)), "{allowed}");
        }
        for denied in [
            "https://auth.openai.com/oauth/authorize",
            "https://auth.openai.com/oauth/authorize?state=fixture#fragment",
            "https://auth.openai.com/oauth/token?state=fixture",
            "https://auth.openai.com:444/oauth/authorize?state=fixture",
            "https://user@auth.openai.com/oauth/authorize?state=fixture",
            "https://auth.openai.com.example.test/oauth/authorize?state=fixture",
            "http://auth.openai.com/oauth/authorize?state=fixture",
            "about:blank",
        ] {
            assert!(!account_authorization_popup(&url(denied)), "{denied}");
        }
    }

    #[test]
    fn owner_view_accepts_only_presentation_state_from_its_server_and_route() {
        let base = "https://localhost:14742";
        let origin = url(base).origin();
        let workspace = r#"{"kind":"workspace","section":"profile","sections":["profile"]}"#;
        assert!(owner_state(&origin, &format!("{base}/admin/profile"), workspace).is_some());
        assert_eq!(
            owner_state(
                &origin,
                &format!("{base}/admin/overview"),
                r#"{"kind":"workspace","section":"overview","sections":["overview","economics"]}"#,
            ),
            Some(AdminState::Workspace {
                section: Some(AdminSection::Overview),
                sections: vec![AdminSection::Overview],
            })
        );
        assert!(
            owner_state(
                &origin,
                &format!("{base}/admin/login"),
                r#"{"kind":"code"}"#
            )
            .is_some()
        );
        for (source, payload) in [
            (
                "https://localhost:14742/admin/overview",
                r#"{"kind":"workspace","section":"overview","sections":["overview","economics","economics"]}"#,
            ),
            ("https://example.org/admin/profile", workspace),
            ("https://localhost:14743/admin/profile", workspace),
            ("http://localhost:14742/admin/profile", workspace),
            ("https://localhost:14742/app/profile", workspace),
            ("https://localhost:14742/admin/login", workspace),
            (
                "https://localhost:14742/admin/login",
                r#"{"kind":"sign-in"}"#,
            ),
            (
                "https://localhost:14742/admin/profile",
                r#"{"kind":"prompting"}"#,
            ),
            (
                "https://localhost:14742/admin/profile",
                r#"{"kind":"workspace","section":"usage","sections":["overview"]}"#,
            ),
            (
                "https://localhost:14742/admin/profile",
                r#"{"kind":"workspace","section":"profile","sections":["profile","profile"]}"#,
            ),
            (
                "https://localhost:14742/admin/profile",
                r#"{"kind":"workspace","section":null,"sections":["unknown"]}"#,
            ),
            (
                "https://localhost:14742/admin/login",
                r#"{"kind":"code","code":"123456"}"#,
            ),
            (
                "https://localhost:14742/admin/login",
                r#"{"kind":"open","path":"file:///C:/hi"}"#,
            ),
        ] {
            assert!(
                owner_state(&origin, source, payload).is_none(),
                "{source}: {payload}"
            );
        }
    }
}
