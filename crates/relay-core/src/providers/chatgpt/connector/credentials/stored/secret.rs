use super::super::error::{CredentialError, CredentialErrorCode};
use super::super::wire::{
    AgentIdentityWire, CREDENTIAL_VERSION, CredentialWire, CredentialWireRef, MAX_SECRET_JSON_BYTES,
};
use super::StoredCodexCredentials;
use crate::providers::chatgpt::{AgentIdentityCredential, OAuthClientKind};

impl StoredCodexCredentials {
    /// Encodes the private credential slot. The result is plaintext, not a transfer format.
    pub fn to_secret_json(&self) -> Result<String, CredentialError> {
        self.validate_siwc_registration(self.siwc.as_ref())?;
        validate_client_credentials(
            self.oauth_client_kind(),
            self.has_oauth(),
            self.agent_identity().is_some(),
        )?;
        let wire = CredentialWireRef::from(self);
        let secret_json = serde_json::to_string(&wire).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "failed to encode stored ChatGPT credentials",
            )
        })?;
        if secret_json.len() > MAX_SECRET_JSON_BYTES {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "stored ChatGPT credentials exceed the size limit",
            ));
        }
        Ok(secret_json)
    }

    /// Decodes a slot from an operator-owned secret store.
    pub fn from_secret_json(secret_json: &str) -> Result<Self, CredentialError> {
        if secret_json.is_empty() || secret_json.len() > MAX_SECRET_JSON_BYTES {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "stored ChatGPT credentials are invalid",
            ));
        }
        let wire: CredentialWire = serde_json::from_str(secret_json).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "stored ChatGPT credentials are invalid",
            )
        })?;
        if wire.version != CREDENTIAL_VERSION {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidVersion,
                "stored ChatGPT credential version is unsupported",
            ));
        }
        validate_client_credentials(
            wire.oauth_client_kind,
            !wire.access_token.is_empty(),
            wire.agent_identity.is_some(),
        )?;
        let agent_identity = wire
            .agent_identity
            .map(|agent| match agent.task_id {
                Some(task_id) => {
                    AgentIdentityCredential::new(agent.private_key, agent.runtime_id, task_id)
                }
                None => AgentIdentityCredential::unregistered(agent.private_key, agent.runtime_id),
            })
            .transpose()
            .map_err(|_| {
                CredentialError::new(
                    CredentialErrorCode::InvalidSecret,
                    "stored Agent Identity credential is invalid",
                )
            })?;
        let identity_only =
            wire.access_token.is_empty() && wire.oauth_client_kind == OAuthClientKind::Siwc;
        let credentials = if identity_only {
            let invalid = || {
                CredentialError::new(
                    CredentialErrorCode::InvalidSecret,
                    "stored SIWC identity-only connection is invalid",
                )
            };
            if wire.refresh_token.is_some()
                || wire.expires_at_ms.is_some()
                || agent_identity.is_some()
                || wire.organization_id.is_some()
                || wire.account_is_fedramp
            {
                return Err(invalid());
            }
            let registration = wire.siwc.as_ref().ok_or_else(invalid)?;
            if wire.provider_account_id.as_deref() != Some(registration.identity_key().as_str())
                || wire.provider_user_id.as_deref() != Some(registration.subject.as_str())
            {
                return Err(invalid());
            }
            Self::new_siwc_identity(
                &wire.local_account_id,
                registration.clone(),
                wire.id_token.ok_or_else(invalid)?,
                wire.email,
                wire.issued_at_ms,
                wire.generation,
            )?
        } else if wire.access_token.is_empty() {
            Self::new_agent_identity(
                &wire.local_account_id,
                agent_identity.ok_or_else(|| {
                    CredentialError::new(
                        CredentialErrorCode::InvalidSecret,
                        "stored ChatGPT credential has no authorization method",
                    )
                })?,
                wire.issued_at_ms,
                wire.generation,
                wire.email,
                wire.provider_account_id,
                wire.provider_user_id,
                wire.organization_id,
                wire.plan_type,
                wire.account_is_fedramp,
            )?
        } else {
            let credentials = Self::new(
                &wire.local_account_id,
                wire.access_token,
                wire.refresh_token,
                wire.id_token,
                wire.expires_at_ms,
                wire.issued_at_ms,
                wire.generation,
                wire.email,
                wire.provider_account_id,
                wire.provider_user_id,
                wire.organization_id,
                wire.plan_type,
                wire.account_is_fedramp,
            )?;
            match agent_identity {
                Some(agent_identity) => credentials.with_agent_identity(agent_identity),
                None => credentials,
            }
        };
        let mut credentials = credentials;
        credentials.refresh_retry = wire.refresh_retry;
        credentials.profile.login_notes.email_link = wire
            .email_link
            .as_deref()
            .and_then(crate::accounts::normalize_login_email_link);
        let basis_points_headers = wire.basis_points_headers;
        credentials
            .with_oauth_client_kind(wire.oauth_client_kind)
            .with_proxy_route(wire.proxy_url, wire.bypass_common_proxy)
            .map(|credentials| {
                credentials.apply_stored_login_material(wire.phone, wire.password, wire.totp_secret)
            })
            .and_then(|credentials| credentials.with_basis_points_headers(basis_points_headers))
            .and_then(|credentials| credentials.with_siwc_registration(wire.siwc))
    }
}

impl<'a> From<&'a StoredCodexCredentials> for CredentialWireRef<'a> {
    fn from(credentials: &'a StoredCodexCredentials) -> Self {
        let profile = &credentials.profile;
        Self {
            version: profile.version,
            oauth_client_kind: credentials.oauth_client_kind(),
            siwc: credentials.siwc_registration(),
            local_account_id: credentials.local_account_id(),
            access_token: credentials.access_token(),
            refresh_token: credentials.refresh_token(),
            id_token: credentials.id_token(),
            expires_at_ms: credentials.expires_at_ms(),
            issued_at_ms: credentials.issued_at_ms,
            generation: credentials.generation,
            refresh_retry: credentials.refresh_retry,
            email: credentials.email(),
            email_link: profile.login_notes.email_link.as_deref(),
            phone: credentials.phone(),
            password: credentials.password(),
            totp_secret: credentials.totp_secret(),
            provider_account_id: credentials.provider_account_id(),
            provider_user_id: credentials.provider_user_id(),
            organization_id: credentials.organization_id(),
            plan_type: credentials.plan_type(),
            account_is_fedramp: profile.account_is_fedramp,
            proxy_url: credentials.proxy_url(),
            bypass_common_proxy: credentials.bypass_common_proxy(),
            agent_identity: credentials.agent_identity().map(|agent| AgentIdentityWire {
                private_key: agent.private_key(),
                runtime_id: agent.runtime_id(),
                task_id: agent.task_id(),
            }),
            basis_points_headers: credentials.basis_points_headers(),
        }
    }
}

fn validate_client_credentials(
    kind: OAuthClientKind,
    has_oauth: bool,
    has_agent_identity: bool,
) -> Result<(), CredentialError> {
    if kind == OAuthClientKind::ExcelBps && (!has_oauth || has_agent_identity) {
        return Err(CredentialError::new(
            CredentialErrorCode::InvalidSecret,
            "Excel OAuth requires its own access token and cannot use Agent Identity",
        ));
    }
    Ok(())
}
