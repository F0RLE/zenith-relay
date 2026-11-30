use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::Response,
};
use ring::{hkdf, hmac};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

/// Durable cookie verifiers for the installer-managed control slots.
pub struct BrowserSessionKeys(hkdf::Prk);

impl BrowserSessionKeys {
    pub fn load(origin: &str, web: &Path) -> Result<Self, &'static str> {
        const INVALID: &str =
            "browser session key must be a private 32-byte file outside the website";
        let file = std::env::var_os("ZENITH_RELAY_HOSTED_BROWSER_KEY_FILE").ok_or(INVALID)?;
        let path = Path::new(&file);
        if path
            .canonicalize()
            .map_err(|_| INVALID)?
            .starts_with(web.canonicalize().map_err(|_| INVALID)?)
        {
            return Err(INVALID);
        }
        let key = crate::vault::read_operator_key(path).map_err(|_| INVALID)?;
        Ok(Self::derive(origin, key.as_ref()))
    }

    fn derive(origin: &str, key: &[u8]) -> Self {
        Self(hkdf::Salt::new(hkdf::HKDF_SHA256, origin.as_bytes()).extract(key))
    }

    fn purpose(&self, label: &[u8]) -> hmac::Key {
        hmac::Key::from(
            self.0
                .expand(&[label], hmac::HMAC_SHA256)
                .expect("valid browser session key length"),
        )
    }

    pub(crate) fn owner(&self) -> hmac::Key {
        self.purpose(b"relay-hosted:owner-browser:v1")
    }

    pub(crate) fn customer(&self) -> hmac::Key {
        self.purpose(b"relay-hosted:customer-browser:v1")
    }

    pub(crate) fn customer_namespace(&self) -> Uuid {
        let tag = hmac::sign(
            &self.purpose(b"relay-hosted:customer-browser-namespace:v1"),
            b"session-list",
        );
        Uuid::from_bytes(tag.as_ref()[..16].try_into().expect("SHA-256 tag"))
    }
}

/// An old login callback may finish during the HTTP drain, but must not issue a
/// browser cookie after logout and new proofs have moved to the other slot.
pub struct BrowserCutover {
    routes: PathBuf,
    slot: String,
}

impl BrowserCutover {
    pub fn load() -> Result<Self, &'static str> {
        let slot = std::env::var("ZENITH_RELAY_HOSTED_SLOT")
            .ok()
            .filter(|s| matches!(s.as_str(), "blue" | "green"))
            .ok_or("expected an installer control slot")?;
        let routes = std::env::var_os("ZENITH_RELAY_HOSTED_ROUTES_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("expected an absolute installer routes directory")?;
        Ok(Self { routes, slot })
    }

    pub fn protect(self, app: Router) -> Router {
        app.layer(middleware::from_fn_with_state(Arc::new(self), issue_cookie))
    }

    fn selected(&self) -> bool {
        let pending = self.routes.join("pending.caddy");
        let check = |file: &Path| -> io::Result<bool> {
            let mut line = String::new();
            BufReader::new(File::open(file)?.take(256)).read_line(&mut line)?;
            let mut marker = line.split_ascii_whitespace();
            Ok(marker.next() == Some("#")
                && marker.next() == Some("relay-rollout-v1")
                && marker.next() == Some(self.slot.as_str()))
        };
        let committed = match check(&pending) {
            Ok(selected) => return selected,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                check(&self.routes.join("active.caddy")).unwrap_or(false)
            }
            Err(_) => return false,
        };
        // A switch may have begun during the read of the committed route.
        match check(&pending) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => committed,
            result => result.unwrap_or(false),
        }
    }
}

fn issues_session(headers: &HeaderMap) -> bool {
    headers.get_all(header::SET_COOKIE).iter().any(|value| {
        value
            .to_str()
            .ok()
            .and_then(|value| value.split(';').next()?.split_once('='))
            .is_some_and(|(name, value)| {
                !value.is_empty()
                    && matches!(name, super::browser::SESSION | crate::identity::SESSION)
            })
    })
}

async fn issue_cookie(
    State(gate): State<Arc<BrowserCutover>>,
    request: Request,
    next: Next,
) -> Response {
    let response = next.run(request).await;
    if !issues_session(response.headers()) || gate.selected() {
        return response;
    }
    let mut response = crate::http::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "sign_in_interrupted",
        "Start sign-in again.",
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_browser_keys_match_across_slots_but_not_origins_or_realms() {
        let origin = "https://relay.example";
        let blue = BrowserSessionKeys::derive(origin, &[1; 32]);
        let green = BrowserSessionKeys::derive(origin, &[1; 32]);
        let foreign = BrowserSessionKeys::derive("https://other.example", &[1; 32]);
        let rotated = BrowserSessionKeys::derive(origin, &[2; 32]);
        let cookie = b"synthetic cookie";
        let tag = hmac::sign(&blue.customer(), cookie);
        assert!(hmac::verify(&green.customer(), cookie, tag.as_ref()).is_ok());
        for key in [green.owner(), foreign.customer(), rotated.customer()] {
            assert!(hmac::verify(&key, cookie, tag.as_ref()).is_err());
        }
        assert_eq!(blue.customer_namespace(), green.customer_namespace());
        assert_ne!(blue.customer_namespace(), foreign.customer_namespace());
        assert_ne!(blue.customer_namespace(), rotated.customer_namespace());
    }

    #[test]
    fn only_the_selected_slot_can_issue_a_cookie_and_logout_is_not_blocked() {
        let temp = tempfile::tempdir().unwrap();
        let gate = |slot: &str| BrowserCutover {
            routes: temp.path().into(),
            slot: slot.into(),
        };
        let active = temp.path().join("active.caddy");
        let pending = temp.path().join("pending.caddy");
        let blue = gate("blue");
        let green = gate("green");
        assert!(!blue.selected());
        std::fs::write(&active, "# relay-rollout-v1 blue digest -\n").unwrap();
        assert!(blue.selected());
        assert!(!green.selected());
        std::fs::write(&pending, "# relay-rollout-v1 green digest prior\n").unwrap();
        assert!(!blue.selected());
        assert!(green.selected());
        atomicwrites::AtomicFile::new(&active, atomicwrites::AllowOverwrite)
            .write(|output| io::copy(&mut File::open(&pending)?, output))
            .unwrap();
        std::fs::remove_file(&pending).unwrap();
        assert!(!blue.selected());
        assert!(green.selected());

        let mut headers = HeaderMap::new();
        headers.insert(
            header::SET_COOKIE,
            HeaderValue::from_static("__Host-relay_admin=; Path=/; Max-Age=0"),
        );
        assert!(!issues_session(&headers));
        headers.insert(
            header::SET_COOKIE,
            HeaderValue::from_static("__Host-relay_customer=synthetic; Secure"),
        );
        assert!(issues_session(&headers));
    }
}
