pub(super) use crate::identity::oidc::NamedProvider as Method;
use crate::{
    config::Config,
    identity::oidc::{self, Wire},
};
use ring::hmac;
use serde::Deserialize;
use std::{env, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerOidcSettings {
    google: Option<ClientSettings>,
    telegram: Option<ClientSettings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientSettings {
    client_id: String,
}

impl OwnerOidcSettings {
    fn configured(&self) -> impl Iterator<Item = (Method, &str)> {
        [
            (Method::Google, &self.google),
            (Method::Telegram, &self.telegram),
        ]
        .into_iter()
        .filter_map(|(m, c)| c.as_ref().map(|c| (m, c.client_id.as_str())))
    }

    pub(crate) fn validate(&self, customer: &[&str]) -> Result<(), &'static str> {
        for (method, id) in self.configured() {
            if !method.valid_client(id) || customer.contains(&id) {
                return Err("invalid or shared owner OIDC client registration");
            }
        }
        Ok(())
    }
}

pub(super) struct Provider {
    pub(super) method: Method,
    pub(super) wire: Wire,
    pub(super) binding: [u8; 32],
    key: hmac::Key,
}

impl Provider {
    pub(super) fn new(method: Method, wire: Wire, origin: &str, key: hmac::Key) -> Self {
        let r = &wire.registration;
        let binding = oidc::tag(
            &key,
            &[
                b"owner-oidc-registration-v1",
                origin.as_bytes(),
                method.name().as_bytes(),
                r.issuer.as_bytes(),
                r.client_id.as_bytes(),
                r.authorization_endpoint.as_bytes(),
                r.token_endpoint.as_bytes(),
                r.jwks_uri.as_bytes(),
            ],
        );
        Self {
            method,
            wire,
            binding,
            key,
        }
    }

    pub(super) fn subject_tag(&self, subject: &str) -> [u8; 32] {
        oidc::tag(
            &self.key,
            &[b"owner-oidc-subject-v1", &self.binding, subject.as_bytes()],
        )
    }
}

pub(super) fn configured(c: &Config, web: Option<&Path>) -> Result<Vec<Provider>, &'static str> {
    let Some(settings) = c.owner_oidc.as_ref() else {
        return Ok(Vec::new());
    };
    if settings.configured().next().is_none() {
        return Ok(Vec::new());
    }
    let path = env::var_os("ZENITH_RELAY_HOSTED_OWNER_OIDC_KEY_FILE")
        .ok_or("owner OIDC key file required")?;
    let path = Path::new(&path);
    if let Some(web) = web
        && path
            .canonicalize()
            .map_err(|_| "owner OIDC key file unavailable")?
            .starts_with(web.canonicalize().map_err(|_| "website unavailable")?)
    {
        return Err("owner OIDC key must be outside the website");
    }
    let raw =
        crate::vault::read_operator_key(path).map_err(|_| "invalid private owner OIDC key file")?;
    let origin = &c.server.public_origin;
    settings
        .configured()
        .map(|(method, id)| {
            let variable = match method {
                Method::Google => "ZENITH_RELAY_HOSTED_OWNER_GOOGLE_SECRET_FILE",
                Method::Telegram => "ZENITH_RELAY_HOSTED_OWNER_TELEGRAM_SECRET_FILE",
            };
            let secret = crate::config::private_credential(variable, web)
                .ok_or("invalid private owner OIDC client secret file")?;
            let redirect = format!(
                "{origin}/api/hosted/v1/auth/admin/{}/callback",
                method.name()
            );
            let wire = Wire::new(method.registration(id), redirect, method.token_auth(secret))?;
            Ok(Provider::new(
                method,
                wire,
                origin,
                hmac::Key::new(hmac::HMAC_SHA256, raw.as_ref()),
            ))
        })
        .collect()
}
