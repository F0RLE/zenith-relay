mod named;
mod token;
mod wire;
pub(crate) use named::NamedProvider;
pub(crate) use oauth2::{CsrfToken as Nonce, PkceCodeVerifier};
use ring::hmac;
use serde::Deserialize;
use url::{Host, Url};
use uuid::Uuid;
pub(super) use wire::{CallbackError, RequestedClaims, callback_fields_with};
pub(crate) use wire::{Failure, Registration, TokenAuth, Wire, callback_fields};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcSettings {
    pub id: Uuid,
    pub issuer: String,
    pub client_id: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    #[serde(default)]
    pub show_as_email: bool,
    pub password_reset_url: Option<String>,
}

impl OidcSettings {
    pub(crate) fn validate(&self, site: &Url) -> Result<(), &'static str> {
        let bad = "invalid customer OIDC registration";
        let parse = |s: &str| {
            let u = Url::parse(s).map_err(|_| bad)?;
            let loopback = matches!(u.host(), Some(Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(u.host(), Some(Host::Ipv6(ip)) if ip.is_loopback());
            if !(u.scheme() == "https"
                || u.scheme() == "http" && site.scheme() == "http" && loopback)
                || !u.has_host()
                || !u.username().is_empty()
                || u.password().is_some()
                || u.query().is_some()
                || u.fragment().is_some()
                || s.len() > 2048
                || s.bytes().any(|c| !c.is_ascii_graphic() || c == b'\\')
                || (u.as_str() != s && u.origin().ascii_serialization() != s)
            {
                return Err(bad);
            }
            Ok(u)
        };
        let iss = parse(&self.issuer)?;
        let endpoints = [
            &self.authorization_endpoint,
            &self.token_endpoint,
            &self.jwks_uri,
        ];
        if self.id.is_nil()
            || !(1..=256).contains(&self.client_id.len())
            || !self.client_id.bytes().all(|b| b.is_ascii_graphic())
            || iss.origin() == site.origin()
            || endpoints[0] == endpoints[1]
            || endpoints[1] == endpoints[2]
            || endpoints[0] == endpoints[2]
        {
            return Err(bad);
        }
        for endpoint in endpoints {
            if parse(endpoint)?.origin() != iss.origin() {
                return Err(bad);
            }
        }
        if let Some(link) = &self.password_reset_url {
            let link = parse(link)?;
            if !self.show_as_email || link.scheme() != "https" || link.origin() != iss.origin() {
                return Err("customer password reset URL must use the HTTPS email issuer origin");
            }
        }
        Ok(())
    }
}

pub(super) struct Provider {
    pub settings: OidcSettings,
    pub binding: [u8; 32],
    digest_key: hmac::Key,
    wire: Wire,
}

pub(crate) fn tag(key: &hmac::Key, fields: &[&[u8]]) -> [u8; 32] {
    let mut ctx = hmac::Context::with_key(key);
    for f in fields {
        ctx.update(&(f.len() as u64).to_be_bytes());
        ctx.update(f);
    }
    ctx.sign().as_ref().try_into().expect("SHA-256")
}

impl Provider {
    pub fn new(s: OidcSettings, origin: &str, secret: &[u8; 32]) -> Result<Self, &'static str> {
        let redirect = format!("{origin}/api/hosted/v1/auth/customer/{}/callback", s.id);
        let digest_key = hmac::Key::new(hmac::HMAC_SHA256, secret);
        let binding = tag(
            &digest_key,
            &[
                b"oidc-binding-v1",
                s.id.as_bytes(),
                s.issuer.as_bytes(),
                s.client_id.as_bytes(),
                s.authorization_endpoint.as_bytes(),
                s.token_endpoint.as_bytes(),
                s.jwks_uri.as_bytes(),
                redirect.as_bytes(),
            ],
        );
        let wire = Wire::new(
            Registration {
                issuer: s.issuer.clone(),
                id_token_issuer_alias: None,
                client_id: s.client_id.clone(),
                scope: "openid",
                authorization_endpoint: s.authorization_endpoint.clone(),
                token_endpoint: s.token_endpoint.clone(),
                jwks_uri: s.jwks_uri.clone(),
            },
            redirect,
            TokenAuth::Public,
        )?;
        Ok(Self {
            settings: s,
            binding,
            digest_key,
            wire,
        })
    }

    pub fn authorize(
        &self,
        state: &str,
        nonce: &Nonce,
        email_link: bool,
        profile: bool,
    ) -> (Url, PkceCodeVerifier) {
        let claims = if email_link {
            RequestedClaims::FreshEmail
        } else if profile && self.settings.show_as_email {
            RequestedClaims::Email
        } else {
            RequestedClaims::Default
        };
        self.wire.authorize_for(state, Some(nonce), claims)
    }

    pub async fn subject(
        &self,
        code: &str,
        verifier: PkceCodeVerifier,
        nonce: Nonce,
        realm_binding: &[u8; 32],
        email_since: Option<u64>,
    ) -> Result<super::providers::VerifiedProof, Failure> {
        let proof = self
            .wire
            .verify_identity(code, verifier, Some(nonce), email_since)
            .await?;
        Ok(super::providers::VerifiedProof {
            digest: self.subject_digest(&proof.subject, realm_binding),
            mail_recipient: None,
            display_name: None,
            email_name: if self.settings.show_as_email {
                proof.email_name
            } else {
                None
            },
        })
    }

    fn subject_digest(&self, sub: &str, realm_binding: &[u8; 32]) -> [u8; 32] {
        if realm_binding != &self.binding {
            return tag(
                &self.digest_key,
                &[
                    b"oidc-federated-subject-v1",
                    realm_binding,
                    &self.binding,
                    sub.as_bytes(),
                ],
            );
        }
        let s = &self.settings;
        tag(
            &self.digest_key,
            &[
                b"oidc-subject-v1",
                s.id.as_bytes(),
                s.issuer.as_bytes(),
                s.client_id.as_bytes(),
                sub.as_bytes(),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_proof_keeps_its_pinned_registration_under_federation() {
        let settings = OidcSettings {
            id: Uuid::new_v4(),
            issuer: "https://identity.example.test".into(),
            client_id: "relay-test".into(),
            authorization_endpoint: "https://identity.example.test/auth".into(),
            token_endpoint: "https://identity.example.test/token".into(),
            jwks_uri: "https://identity.example.test/keys".into(),
            show_as_email: false,
            password_reset_url: None,
        };
        let build =
            |settings| Provider::new(settings, "https://relay.example.test", &[42; 32]).unwrap();
        let custom = build(settings.clone());
        let federation = [32; 32];
        let federated = custom.subject_digest("fixture-subject", &federation);
        assert_ne!(
            federated,
            custom.subject_digest("fixture-subject", &custom.binding)
        );
        let relabeled = build(OidcSettings {
            show_as_email: true,
            password_reset_url: Some("https://identity.example.test/reset".into()),
            ..settings.clone()
        });
        assert_eq!(
            relabeled.subject_digest("fixture-subject", &federation),
            federated
        );

        let moved = OidcSettings {
            jwks_uri: "https://identity.example.test/other-keys".into(),
            ..settings
        };
        assert_ne!(
            build(moved).subject_digest("fixture-subject", &federation),
            federated
        );
    }
}
