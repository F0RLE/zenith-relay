use super::super::sanitization::*;
use super::super::source_file::ImportSourceFile;
use super::super::*;
use super::credentials::ImportCredentialChoice;
use super::identity::{ImportIdentityInput, stable_import_identity};
use super::profile::ImportProfile;

pub(super) struct AssembleImport<'a> {
    pub(super) ordinal: usize,
    pub(super) format: ImportFormat,
    pub(super) proxy: Option<url::Url>,
    pub(super) import_object: &'a Map<String, Value>,
    pub(super) meta: Option<&'a Map<String, Value>>,
    pub(super) tags_value: Option<&'a Value>,
    pub(super) choice: ImportCredentialChoice,
    pub(super) secrets: ImportSecretMaterial,
    pub(super) profile: ImportProfile,
}

pub(super) fn assemble_parsed_item(
    import_input: AssembleImport<'_>,
    source_file: &mut ImportSourceFile<'_>,
) -> Result<ParsedItem, ImportIssue> {
    let AssembleImport {
        ordinal,
        format,
        proxy,
        import_object,
        meta,
        tags_value,
        choice:
            ImportCredentialChoice {
                auth_mode,
                explicit_auth_declared,
                mut warnings,
            },
        secrets,
        profile:
            ImportProfile {
                email,
                email_in_document,
                phone,
                password,
                totp_secret,
                account_id,
                chatgpt_user_id,
                organization_id,
                mut plan,
                mut expires_at,
                mut subscription_expires_at,
                base_url,
                base_url_supplied,
                protocol,
                protocol_supplied,
                priority,
                account_is_fedramp,
                metadata_rejected,
            },
    } = import_input;
    let email_value = email.as_deref();
    let import_identity = stable_import_identity(ImportIdentityInput {
        auth_mode,
        secrets: &secrets,
        account_id: account_id.as_deref(),
        chatgpt_user_id: chatgpt_user_id.as_deref(),
        email: email_value,
        base_url: base_url.as_deref(),
    })?;
    let identity = email_value
        .map(mask_email)
        .or_else(|| account_id.as_deref().map(mask_identifier))
        .unwrap_or_else(|| format!("imported-{}", ordinal + 1));
    let fallback_label = match auth_mode {
        ImportAuthMode::ApiKey => format!("API source {}", ordinal + 1),
        _ => format!("Account {}", ordinal + 1),
    };
    let label_value = string_field(
        import_object,
        &[
            "name",
            "label",
            "account_name",
            "accountName",
            "api_provider_name",
            "apiProviderName",
        ],
    )
    .or_else(|| meta.and_then(|metadata_object| string_field(metadata_object, &["name", "label"])));
    let mut label = safe_label(label_value).unwrap_or_else(|| identity.clone());
    if label == "unknown" || label.is_empty() {
        label = fallback_label;
    }
    let sensitive_values = [
        proxy.as_ref().map(url::Url::as_str),
        proxy
            .as_ref()
            .map(url::Url::username)
            .filter(|s| !s.is_empty()),
        proxy.as_ref().and_then(url::Url::password),
        secrets.api_key(),
        secrets.access_token(),
        secrets.refresh_token(),
        secrets.id_token(),
        secrets.agent_private_key(),
        email_value,
        phone.as_deref(),
        password.as_deref(),
        totp_secret.as_deref(),
    ];
    label = redact_label_secrets(label, sensitive_values, &identity);
    let (tags, tags_rejected) = safe_import_tags(tags_value, &sensitive_values);
    if metadata_rejected || tags_rejected {
        warnings.push(ImportWarning::new(
            ImportWarningCode::InvalidMetadataIgnored,
        ));
    }
    redact_optional_metadata(&mut plan, &sensitive_values);
    redact_optional_metadata(&mut expires_at, &sensitive_values);
    redact_optional_metadata(&mut subscription_expires_at, &sensitive_values);
    let preview_source_file =
        source_file.preview_name(|name| redact_file_name_with(name, &sensitive_values));
    let (identity_key, item_id) =
        import_identity.with_row_id(source_file.name(), ordinal, auth_mode);

    let source_name = match format {
        ImportFormat::PortableAccountBundleV1 => "portable_account_bundle",
        ImportFormat::NineRouterBackup => "nine_router_backup",
        ImportFormat::ZenithV1 | ImportFormat::ZenithV2 => "zenith",
        _ if explicit_auth_declared => "codex_auth_json",
        _ if auth_mode == ImportAuthMode::ApiKey => "api_key_json",
        _ => "token_json",
    }
    .to_string();
    let secrets = secrets.retain_selected(auth_mode);
    let preview = ImportPreviewRow {
        item_id: item_id.clone(),
        bundle_route: None,
        restore_notes: None,
        bundle_proxy_endpoint: proxy.as_ref().map(|url| url.origin().ascii_serialization()),
        source_file: preview_source_file,
        label: label.clone(),
        identity,
        auth_mode,
        oauth_client_kind: secrets
            .has_tokens()
            .then(|| secrets.oauth_client_kind().unwrap_or_default()),
        source_name,
        quota_status: ImportQuotaStatus::Skipped,
        status: ImportPreviewStatus::Ready,
        plan,
        expires_at,
        subscription_expires_at,
        error: None,
        default_selected: true,
        selectable: true,
        existing: false,
        warnings,
    };
    let parsed_import_item = ParsedImportItem {
        item_id,
        source_format: format,
        bundle_proxy_hint: proxy.as_ref().and_then(|_| {
            if format != ImportFormat::ZenithV2 {
                return None;
            }
            let hint =
                crate::accounts::AccountProxyHint::deserialize(import_object.get("proxyHint")?)
                    .ok()?;
            hint.normalized()
        }),
        bundle_proxy_url: proxy.map(|url| RedactedValue::new(String::from(url))),
        identity_key,
        label,
        account_id,
        chatgpt_user_id,
        organization_id,
        base_url,
        base_url_supplied,
        protocol,
        protocol_supplied,
        priority,
        expires_at_ms: preview
            .expires_at
            .as_deref()
            .and_then(crate::providers::chatgpt::parse_subscription_timestamp_text),
        account_is_fedramp,
        tags,
        login_notes: AccountLoginNotes {
            email,
            email_link: None,
            phone,
            password,
            totp_secret,
        },
        email_in_document,
        secrets,
    };
    Ok(ParsedItem {
        preview,
        parsed_item: parsed_import_item,
    })
}
