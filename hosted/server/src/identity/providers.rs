use super::oidc::{self, Failure, NamedProvider, Nonce, PkceCodeVerifier, RequestedClaims, Wire};
use crate::config::{self, Config};
use ring::hmac;
use serde::Deserialize;
use sqlx::PgPool;
use std::path::Path;
use url::Url;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomerFederationSettings {
    id: Uuid,
    google: Option<Client>,
    telegram: Option<Client>,
    pub(super) email: Option<super::email::Settings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Client {
    client_id: String,
}

impl CustomerFederationSettings {
    pub(crate) fn clients(&self) -> impl Iterator<Item = (NamedProvider, &str)> {
        [
            (NamedProvider::Google, &self.google),
            (NamedProvider::Telegram, &self.telegram),
        ]
        .into_iter()
        .filter_map(|(method, client)| Some((method, client.as_ref()?.client_id.as_str())))
    }

    pub(crate) fn validate(
        &self,
        site: &Url,
        legacy: Option<&oidc::OidcSettings>,
    ) -> Result<(), &'static str> {
        if site.scheme() != "https"
            || self.id.is_nil()
            || (self.email.is_none() && self.clients().next().is_none())
            || legacy.is_some_and(|legacy| legacy.id != self.id)
            || self.clients().any(|(method, client)| {
                !method.valid_client(client)
                    || legacy.is_some_and(|legacy| legacy.client_id == client)
            })
        {
            return Err("invalid customer federation registration");
        }
        if let Some(email) = &self.email {
            email.validate(site)?;
        }
        Ok(())
    }
}

pub(super) struct Realm {
    pub id: Uuid,
    pub issuer: String,
    pub client_id: String,
    pub binding: [u8; 32],
}

pub(super) enum Provider {
    Custom(Box<oidc::Provider>),
    Named {
        method: NamedProvider,
        wire: Box<Wire>,
        subject_key: hmac::Key,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProofMethod {
    Email,
    Oidc,
    Named(NamedProvider),
}

pub(super) struct VerifiedProof {
    pub digest: [u8; 32],
    pub mail_recipient: Option<Vec<u8>>,
    pub display_name: Option<String>,
    pub email_name: Option<String>,
}

impl ProofMethod {
    pub fn name(self) -> &'static str {
        match self {
            Self::Email => super::email::METHOD,
            Self::Oidc => "oidc",
            Self::Named(method) => method.name(),
        }
    }
}

impl Provider {
    pub fn route(&self) -> String {
        match self {
            Self::Custom(provider) => provider.settings.id.to_string(),
            Self::Named { method, .. } => method.name().into(),
        }
    }

    pub(super) fn email_login_method(&self) -> Option<Uuid> {
        match self {
            Self::Custom(provider) if provider.settings.show_as_email => Some(provider.settings.id),
            _ => None,
        }
    }

    pub(super) fn password_reset_url(&self) -> Option<&str> {
        match self {
            Self::Custom(provider) if provider.settings.show_as_email => {
                provider.settings.password_reset_url.as_deref()
            }
            _ => None,
        }
    }

    pub fn method(&self) -> ProofMethod {
        match self {
            Self::Custom(_) => ProofMethod::Oidc,
            Self::Named { method, .. } => ProofMethod::Named(*method),
        }
    }

    pub fn link_method(&self) -> Option<ProofMethod> {
        let method = self.method();
        (method != ProofMethod::Oidc || self.email_login_method().is_some()).then_some(method)
    }

    pub fn issuer(&self) -> &str {
        match self {
            Self::Custom(provider) => &provider.settings.issuer,
            Self::Named { wire, .. } => &wire.registration.issuer,
        }
    }

    pub fn authorize(
        &self,
        state: &str,
        nonce: &Nonce,
        email_link: bool,
        profile: bool,
    ) -> (Url, PkceCodeVerifier) {
        match self {
            Self::Custom(provider) => provider.authorize(state, nonce, email_link, profile),
            Self::Named { method, wire, .. } => {
                let claims = match (method, profile) {
                    (NamedProvider::Google, true) => RequestedClaims::GoogleProfile,
                    (NamedProvider::Telegram, true) => RequestedClaims::TelegramProfile,
                    (_, false) => RequestedClaims::Default,
                };
                let (mut url, verifier) =
                    wire.authorize_for(state, method.uses_nonce().then_some(nonce), claims);
                if *method == NamedProvider::Google {
                    url.query_pairs_mut()
                        .append_pair("prompt", "select_account");
                }
                (url, verifier)
            }
        }
    }

    pub async fn subject(
        &self,
        code: &str,
        verifier: PkceCodeVerifier,
        nonce: Nonce,
        realm_binding: &[u8; 32],
        email_since: Option<u64>,
    ) -> Result<VerifiedProof, Failure> {
        match self {
            Self::Custom(provider) => {
                provider
                    .subject(code, verifier, nonce, realm_binding, email_since)
                    .await
            }
            Self::Named {
                method,
                wire,
                subject_key,
            } => {
                let identity = wire
                    .verify_identity(code, verifier, method.uses_nonce().then_some(nonce), None)
                    .await?;
                Ok(VerifiedProof {
                    digest: oidc::tag(subject_key, &[identity.subject.as_bytes()]),
                    mail_recipient: None,
                    display_name: match method {
                        NamedProvider::Google => identity.profile_name.or(identity.email_name),
                        NamedProvider::Telegram => identity.profile_name,
                    },
                    email_name: None,
                })
            }
        }
    }
}

pub(super) async fn select_realm(
    pool: &PgPool,
    origin: &str,
    key: &[u8; 32],
    federation_id: Option<Uuid>,
    custom: Option<&oidc::Provider>,
) -> Result<Realm, &'static str> {
    let federated = federation_id.map(|id| {
        let issuer = format!("{origin}/identity/customer");
        Realm {
            id,
            binding: oidc::tag(
                &hmac::Key::new(hmac::HMAC_SHA256, key),
                &[b"customer-realm-v1", id.as_bytes(), issuer.as_bytes()],
            ),
            issuer,
            client_id: "relay-hosted".into(),
        }
    });
    let custom = custom.map(|provider| Realm {
        id: provider.settings.id,
        issuer: provider.settings.issuer.clone(),
        client_id: provider.settings.client_id.clone(),
        binding: provider.binding,
    });
    // Both registrations use the same UUID. Keep its stored binding; on a fresh
    // installation prefer federation so the custom method can be removed later.
    for realm in [federated, custom].into_iter().flatten() {
        let matches = sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.customer_binding_matches($1,$2,$3,$4)",
        )
        .bind(realm.id)
        .bind(&realm.issuer)
        .bind(&realm.client_id)
        .bind(realm.binding.as_slice())
        .fetch_one(pool)
        .await
        .map_err(|_| "customer registration unavailable")?;
        if matches {
            return Ok(realm);
        }
    }
    Err("customer identity registration or digest key does not match this installation")
}

pub(super) async fn configured(
    config: &Config,
    pool: &PgPool,
    web: Option<&Path>,
    key: &[u8; 32],
) -> Result<(Realm, Vec<Provider>), &'static str> {
    let origin = &config.server.public_origin;
    let custom = config
        .customer_oidc
        .as_ref()
        .map(|settings| oidc::Provider::new(settings.clone(), origin, key))
        .transpose()?;
    let named = config.customer_federation.as_ref();
    let realm = select_realm(pool, origin, key, named.map(|f| f.id), custom.as_ref()).await?;

    let mut providers = Vec::with_capacity(3);
    for (method, client) in named
        .into_iter()
        .flat_map(CustomerFederationSettings::clients)
    {
        let (variable, invalid_secret) = match method {
            NamedProvider::Google => (
                "ZENITH_RELAY_HOSTED_CUSTOMER_GOOGLE_SECRET_FILE",
                "invalid private customer Google client secret file",
            ),
            NamedProvider::Telegram => (
                "ZENITH_RELAY_HOSTED_CUSTOMER_TELEGRAM_SECRET_FILE",
                "invalid private customer Telegram client secret file",
            ),
        };
        let secret = config::private_credential(variable, web).ok_or(invalid_secret)?;
        let registration = method.registration(client);
        let method_key = oidc::tag(
            &hmac::Key::new(hmac::HMAC_SHA256, key),
            &[
                b"customer-method-subject-v1",
                &realm.binding,
                method.name().as_bytes(),
                registration.issuer.as_bytes(),
                client.as_bytes(),
            ],
        );
        let redirect = format!(
            "{origin}/api/hosted/v1/auth/customer/{}/callback",
            method.name()
        );
        let wire = Wire::new(registration, redirect, method.token_auth(secret))?;
        providers.push(Provider::Named {
            method,
            wire: Box::new(wire),
            subject_key: hmac::Key::new(hmac::HMAC_SHA256, &method_key),
        });
    }
    if let Some(custom) = custom {
        providers.push(Provider::Custom(Box::new(custom)));
    }
    Ok((realm, providers))
}
