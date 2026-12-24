use super::super::*;
use super::vocabulary::*;

pub(super) struct ImportCredentialChoice {
    pub(super) auth_mode: ImportAuthMode,
    pub(super) explicit_auth_declared: bool,
    pub(super) warnings: Vec<ImportWarning>,
}

impl ImportSecretMaterial {
    pub(super) fn has_tokens(&self) -> bool {
        self.access_token.is_some() || self.refresh_token.is_some() || self.id_token.is_some()
    }

    pub(super) fn has_agent_fields(&self) -> bool {
        self.agent_private_key.is_some()
            || self.agent_runtime_id.is_some()
            || self.agent_task_id.is_some()
    }

    pub(super) fn retain_selected(mut self, mode: ImportAuthMode) -> Self {
        if mode == ImportAuthMode::ApiKey {
            return Self {
                api_key: self.api_key,
                ..Self::default()
            };
        }
        self.api_key = None;
        if !self.has_tokens() {
            self.basis_points_headers = None;
            self.oauth_client_kind = None;
        }
        self
    }
}

pub(super) fn choose_import_credentials(
    material: &ImportSecretMaterial,
    explicit_auth_mode: Option<&str>,
) -> Result<ImportCredentialChoice, ImportIssue> {
    let has_api_key = material.api_key.is_some();
    let has_tokens = material.has_tokens();
    let has_agent_identity = material.has_agent_fields();
    if has_agent_identity
        && (material.agent_private_key.is_none() || material.agent_runtime_id.is_none())
    {
        return Err(ImportIssue::new(
            ImportIssueCode::InvalidCredentials,
            "Agent Identity import requires a private key and runtime id",
        ));
    }
    let has_account_credentials = has_tokens || has_agent_identity;
    if !has_api_key && !has_account_credentials {
        return Err(ImportIssue::new(
            ImportIssueCode::MissingCredentials,
            "import item has no supported credential",
        ));
    }
    let explicit_oauth = explicit_auth_mode.is_some_and(is_oauth_mode);
    let explicit_agent_identity = explicit_auth_mode.is_some_and(is_agent_identity_mode);
    let explicit_api_key = explicit_auth_mode.is_some_and(is_api_key_mode);
    let mut warnings = Vec::new();
    let use_api_key = if has_api_key && has_account_credentials {
        if explicit_api_key || explicit_oauth || explicit_agent_identity {
            warnings.push(ImportWarning::new(
                ImportWarningCode::UnusedCredentialsIgnored,
            ));
            explicit_api_key
        } else {
            return Err(ImportIssue::new(
                ImportIssueCode::AmbiguousCredentials,
                "import item mixes an API key with account credentials",
            ));
        }
    } else {
        has_api_key
    };
    let access_token_present = material.access_token.is_some();
    let refresh_token_present = material.refresh_token.is_some();
    if !use_api_key
        && has_tokens
        && !access_token_present
        && !refresh_token_present
        && material.siwc_registration.is_none()
    {
        return Err(ImportIssue::new(
            ImportIssueCode::InvalidCredentials,
            "token import requires an access or refresh token",
        ));
    }

    let auth_mode = if use_api_key {
        ImportAuthMode::ApiKey
    } else if has_agent_identity {
        ImportAuthMode::AgentIdentity
    } else if explicit_oauth {
        ImportAuthMode::OAuth
    } else {
        if explicit_auth_mode.is_some_and(|mode| !is_token_mode(mode)) {
            warnings.push(ImportWarning::new(ImportWarningCode::UnknownAuthMode));
        }
        ImportAuthMode::ImportedToken
    };
    if !use_api_key && access_token_present && !refresh_token_present {
        warnings.push(ImportWarning::new(ImportWarningCode::AccessTokenOnly));
    }
    if !use_api_key && !access_token_present && refresh_token_present {
        warnings.push(ImportWarning::new(
            ImportWarningCode::RefreshExchangeRequired,
        ));
    }
    Ok(ImportCredentialChoice {
        auth_mode,
        explicit_auth_declared: explicit_auth_mode.is_some(),
        warnings,
    })
}
