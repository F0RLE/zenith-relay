use super::super::sanitization::sha256_hex;
use super::super::*;
use super::jwt::chatgpt_token_identity_key;

pub(super) struct ImportIdentityInput<'a> {
    pub(super) ordinal: usize,
    pub(super) source_file: Option<&'a str>,
    pub(super) auth_mode: ImportAuthMode,
    pub(super) secrets: &'a ImportSecretMaterial,
    pub(super) account_id: Option<&'a str>,
    pub(super) chatgpt_user_id: Option<&'a str>,
    pub(super) email: Option<&'a str>,
    pub(super) base_url: Option<&'a str>,
}

pub(super) struct ImportIdentity {
    pub(super) identity_key: String,
    pub(super) item_id: String,
}

pub(super) fn stable_import_identity(
    input: ImportIdentityInput<'_>,
) -> Result<ImportIdentity, ImportIssue> {
    let ImportIdentityInput {
        ordinal,
        source_file,
        auth_mode,
        secrets,
        account_id,
        chatgpt_user_id,
        email,
        base_url,
    } = input;
    let use_api_key = auth_mode == ImportAuthMode::ApiKey;
    let scope_key = |key: String| {
        if use_api_key {
            key
        } else {
            secrets
                .oauth_client_kind()
                .unwrap_or_default()
                .scope_identity_key(&key)
        }
    };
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
    let (identity_key, item_key) = if let Some(key) = known_key {
        let key = scope_key(key);
        (key.clone(), key)
    } else {
        let tag = if use_api_key {
            "api-key-without-identity"
        } else {
            "token-without-identity"
        };
        (
            scope_key(sha256_hex(tag, Some(credential_fingerprint), base_url)),
            scope_key(sha256_hex(
                &format!(
                    "{}:{}:{}",
                    source_file.unwrap_or("pasted"),
                    ordinal,
                    auth_mode.as_str()
                ),
                None,
                None,
            )),
        )
    };
    let item_id = format!("import_{}", &item_key[..16]);
    Ok(ImportIdentity {
        identity_key,
        item_id,
    })
}
