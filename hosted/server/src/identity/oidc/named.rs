use super::{Nonce, Registration, TokenAuth};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NamedProvider {
    Google,
    Telegram,
}

impl NamedProvider {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Telegram => "telegram",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "google" => Some(Self::Google),
            "telegram" => Some(Self::Telegram),
            _ => None,
        }
    }

    pub(crate) fn valid_client(self, id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 256
            && match self {
                Self::Google => {
                    id.strip_suffix(".apps.googleusercontent.com")
                        .is_some_and(|stem| {
                            !stem.is_empty()
                                && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        })
                }
                Self::Telegram => id.bytes().all(|b| b.is_ascii_digit()) && !id.starts_with('0'),
            }
    }

    pub(crate) fn uses_nonce(self) -> bool {
        // Telegram's documented code exchange binds the proof with state and PKCE.
        self == Self::Google
    }

    pub(crate) fn nonce(self) -> Option<Nonce> {
        self.uses_nonce().then(Nonce::new_random)
    }

    pub(crate) fn registration(self, client_id: &str) -> Registration {
        let (issuer, scope, authorization_endpoint, token_endpoint, jwks_uri) = match self {
            Self::Google => (
                "https://accounts.google.com",
                "openid email",
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                "https://www.googleapis.com/oauth2/v3/certs",
            ),
            Self::Telegram => (
                "https://oauth.telegram.org",
                "openid",
                "https://oauth.telegram.org/auth",
                "https://oauth.telegram.org/token",
                "https://oauth.telegram.org/.well-known/jwks.json",
            ),
        };
        Registration {
            issuer: issuer.into(),
            id_token_issuer_alias: (self == Self::Google).then_some("accounts.google.com"),
            client_id: client_id.into(),
            scope,
            authorization_endpoint: authorization_endpoint.into(),
            token_endpoint: token_endpoint.into(),
            jwks_uri: jwks_uri.into(),
        }
    }

    pub(crate) fn token_auth(self, secret: Zeroizing<String>) -> TokenAuth {
        match self {
            Self::Google => TokenAuth::SecretPost(secret),
            Self::Telegram => TokenAuth::SecretBasic(secret),
        }
    }
}
