//! Installation trust for provider credentials. A management pairing is not
//! a signing key. Only this typed envelope may be signed by Desktop.
use ring::{
    digest::{SHA256, digest},
    rand::SystemRandom,
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const LIFETIME_MS: u64 = 60_000;
const DOMAIN: &[u8] = b"zenith-relay/desktop-authorization/v1\0";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    SignIn,
    CompleteSignIn,
    LoginNotes,
    Import,
    Export,
    Source,
    Proxy,
    Enable,
}

/// Canonical relative API paths only. Reject encoded path components, queries
/// and alternate verbs; neither the web app nor a header supplies the action.
pub fn operation(method: &str, path: &str) -> Option<Operation> {
    classify(method, path, |value| {
        Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
    })
}

/// Match the server's route templates before parsing a concrete request path.
/// A malformed or noncanonical key cannot turn a protected route into a public one.
pub fn protected_route(method: &str, template: &str) -> bool {
    classify(method, template, |value| value == "{id}").is_some()
}

fn classify(method: &str, path: &str, id: impl Fn(&str) -> bool) -> Option<Operation> {
    use Operation::*;
    let parts = path.split('/').collect::<Vec<_>>();
    match (method, parts.as_slice()) {
        ("POST", ["admin", "local-accounts", "sign-in"]) => Some(SignIn),
        ("POST", ["admin", "local-accounts", "sign-in", key, "callback"]) if id(key) => {
            Some(CompleteSignIn)
        }
        ("POST" | "PATCH", ["admin", "local-accounts", key, "notes"]) if id(key) => {
            Some(LoginNotes)
        }
        ("POST", ["admin", "local-accounts", "import"]) => Some(Import),
        ("POST", ["admin", "local-accounts", "import", key]) if id(key) => Some(Import),
        ("POST", ["admin", "local-accounts", "export"]) => Some(Export),
        ("POST", ["admin", "connections", "intake"]) => Some(Source),
        ("POST", ["admin", "connections", key, "configuration"]) if id(key) => Some(Source),
        ("POST", ["admin", "proxies", "import"]) => Some(Proxy),
        ("POST", ["admin", "local-accounts", key, "settings"]) if id(key) => Some(Proxy),
        ("POST", ["admin", "desktop-auth", "enable", "options"]) => Some(Enable),
        _ => None,
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub id: Uuid,
    pub installation: Uuid,
    pub grant: Uuid,
    pub origin: String,
    pub expires_at_ms: u64,
    pub method: String,
    pub path: String,
    pub body_sha256: String,
}

impl Challenge {
    pub fn action(&self, origin: &str, now_ms: u64) -> Option<Operation> {
        if self.origin != origin
            || !url::Url::parse(origin)
                .is_ok_and(|u| u.scheme() == "https" && u.origin().ascii_serialization() == origin)
            || self.id.is_nil()
            || self.installation.is_nil()
            || self.grant.is_nil()
            || self.expires_at_ms <= now_ms
            || self.expires_at_ms - now_ms > LIFETIME_MS
            || self.path.len() > 256
            || self.body_sha256.len() != 64
            || !self.body_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        operation(&self.method, &self.path)
    }

    fn message(&self) -> Option<Vec<u8>> {
        let mut bytes = DOMAIN.to_vec();
        serde_json::to_writer(&mut bytes, self).ok()?;
        Some(bytes)
    }

    pub fn verify(&self, public: &[u8], signature: &[u8], body: &[u8]) -> bool {
        hex::encode(digest(&SHA256, body)) == self.body_sha256
            && self.message().is_some_and(|msg| {
                UnparsedPublicKey::new(&ED25519, public)
                    .verify(&msg, signature)
                    .is_ok()
            })
    }
}

/// No Debug, Clone or Serialize. The PKCS#8 document only goes into the
/// installation's credential store, never an IPC response.
pub struct InstallationKey(Ed25519KeyPair);

impl InstallationKey {
    pub fn slot(origin: &str, installation: Uuid) -> String {
        let server = hex::encode(digest(&SHA256, origin.as_bytes()));
        format!("hosted/authorization/v1/{server}/{installation}")
    }

    pub fn generate_record() -> Option<Zeroizing<String>> {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).ok()?;
        Some(Zeroizing::new(hex::encode(doc.as_ref())))
    }

    pub fn load(record: &str) -> Option<Self> {
        let doc = Zeroizing::new(hex::decode(record).ok()?);
        Ed25519KeyPair::from_pkcs8(&doc).ok().map(Self)
    }

    pub fn public(&self) -> String {
        hex::encode(self.0.public_key().as_ref())
    }

    pub fn approve(&self, request: &Challenge, origin: &str, now_ms: u64) -> Option<String> {
        request.action(origin, now_ms)?;
        Some(hex::encode(self.0.sign(&request.message()?).as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_action_is_bound_to_the_exact_request_and_installation() {
        let key = InstallationKey::load(&InstallationKey::generate_record().unwrap()).unwrap();
        let origin = "https://relay.example.test";
        let body = br#"{"connector_id":"fixture","revision":3}"#;
        let mut challenge = Challenge {
            id: Uuid::from_u128(1),
            installation: Uuid::from_u128(2),
            grant: Uuid::from_u128(3),
            origin: origin.into(),
            expires_at_ms: 60001,
            method: "POST".into(),
            path: "admin/local-accounts/sign-in".into(),
            body_sha256: hex::encode(digest(&SHA256, body)),
        };
        assert!(key.approve(&challenge, origin, 60001).is_none());
        assert!(
            key.approve(&challenge, "https://other.example.test", 1)
                .is_none()
        );
        let signature = hex::decode(key.approve(&challenge, origin, 1).unwrap()).unwrap();
        let public = hex::decode(key.public()).unwrap();
        assert!(challenge.verify(&public, &signature, body));
        assert!(!challenge.verify(&public, &signature, b"{}"));
        challenge.id = Uuid::from_u128(9);
        assert!(!challenge.verify(&public, &signature, body));
        challenge.path = "admin/local-accounts/sign-in?other".into();
        assert!(key.approve(&challenge, origin, 1).is_none());
    }
}
