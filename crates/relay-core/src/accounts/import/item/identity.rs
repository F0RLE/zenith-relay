use super::super::sanitization::sha256_hex;
use super::super::*;
use super::jwt::chatgpt_token_identity_key;

pub(super) struct ImportIdentityInput<'a> {
    pub(super) auth_mode: ImportAuthMode,
    pub(super) secrets: &'a ImportSecretMaterial,
    pub(super) account_id: Option<&'a str>,
    pub(super) chatgpt_user_id: Option<&'a str>,
    pub(super) email: Option<&'a str>,
    pub(super) base_url: Option<&'a str>,
}

pub(super) enum ImportIdentity {
    Known(String),
    Positional {
        identity_key: String,
        client_scope: Option<OAuthClientKind>,
    },
}

impl ImportIdentity {
    pub(super) fn with_row_id(
        self,
        source_file: Option<&str>,
        ordinal: usize,
        auth_mode: ImportAuthMode,
    ) -> (String, String) {
        let item_id = |key: &str| format!("import_{}", &key[..16]);
        match self {
            Self::Known(key) => {
                let id = item_id(&key);
                (key, id)
            }
            Self::Positional {
                identity_key,
                client_scope,
            } => {
                let source = source_file.unwrap_or("pasted");
                let seed = format!("{source}:{ordinal}:{}", auth_mode.as_str());
                let key = scope_identity_key(sha256_hex(&seed, None, None), client_scope);
                (identity_key, item_id(&key))
            }
        }
    }
}

fn scope_identity_key(key: String, client_scope: Option<OAuthClientKind>) -> String {
    match client_scope {
        Some(kind) => kind.scope_identity_key(&key),
        None => key,
    }
}

pub(super) fn stable_import_identity(
    input: ImportIdentityInput<'_>,
) -> Result<ImportIdentity, ImportIssue> {
    let ImportIdentityInput {
        auth_mode,
        secrets,
        account_id,
        chatgpt_user_id,
        email,
        base_url,
    } = input;
    let use_api_key = auth_mode == ImportAuthMode::ApiKey;
    let client_scope = (!use_api_key).then(|| secrets.oauth_client_kind().unwrap_or_default());
    let known_key = if use_api_key {
        account_id
            .map(|account_id| format!("account:{}", account_id.to_ascii_lowercase()))
            .or_else(|| email.map(|email| format!("email:{}", email.trim().to_ascii_lowercase())))
            .map(|seed| {
                sha256_hex(
                    &format!("api:{}:{seed}", base_url.unwrap_or("default")),
                    None,
                    None,
                )
            })
    } else {
        chatgpt_token_identity_key(account_id, chatgpt_user_id, email)
    };
    let credential_fingerprint = match auth_mode {
        ImportAuthMode::ApiKey => secrets.api_key(),
        ImportAuthMode::AgentIdentity => secrets.agent_private_key(),
        _ => secrets
            .refresh_token()
            .or(secrets.access_token())
            .or(secrets.id_token()),
    }
    .ok_or_else(|| {
        ImportIssue::new(
            ImportIssueCode::MissingCredentials,
            "import item has no supported credential",
        )
    })?;
    if let Some(key) = known_key {
        Ok(ImportIdentity::Known(scope_identity_key(key, client_scope)))
    } else {
        let tag = if use_api_key {
            "api-key-without-identity"
        } else {
            "token-without-identity"
        };
        Ok(ImportIdentity::Positional {
            identity_key: scope_identity_key(
                sha256_hex(tag, Some(credential_fingerprint), base_url),
                client_scope,
            ),
            client_scope,
        })
    }
}
