use super::super::transfer_tags::collect_transfer_tags;
use super::build::{object, optional_timestamp, strip_nulls, timestamp, validation};
use super::{AccountExportCredential, AccountExportFormat};
use crate::Result;
use crate::error_codes;
use serde_json::{Map, Value, json};
struct AccountExportContext<'a> {
    account: &'a AccountExportCredential,
    exported_at: &'a str,
    expires_at: Option<String>,
    subscription_expires_at: Option<String>,
    created_at: String,
    issued_at: String,
    expires_in: Option<u64>,
}

impl<'a> AccountExportContext<'a> {
    fn new(
        account: &'a AccountExportCredential,
        exported_at_ms: u64,
        exported_at: &'a str,
    ) -> Result<Self> {
        Ok(Self {
            account,
            exported_at,
            expires_at: optional_timestamp(account.expires_at_ms)?,
            subscription_expires_at: optional_timestamp(account.subscription_active_until_ms)?,
            created_at: timestamp(if account.created_at_ms == 0 {
                account.issued_at_ms
            } else {
                account.created_at_ms
            })?,
            issued_at: timestamp(account.issued_at_ms)?,
            expires_in: account
                .expires_at_ms
                .and_then(|expires_at| expires_at.checked_sub(exported_at_ms))
                .map(|milliseconds| milliseconds / 1_000),
        })
    }
}

pub(super) fn build_account_export(
    format: AccountExportFormat,
    account: &AccountExportCredential,
    exported_at_ms: u64,
    exported_at: &str,
) -> Result<Value> {
    if account.oauth_client_kind == crate::providers::chatgpt::OAuthClientKind::Siwc
        && format != AccountExportFormat::Zenith
    {
        return Err(super::build::validation(
            "SIWC credentials require a Zenith export; Codex formats cannot retain the registration",
        ));
    }
    if account.oauth_client_kind == crate::providers::chatgpt::OAuthClientKind::ExcelBps
        && !matches!(
            format,
            AccountExportFormat::Zenith | AccountExportFormat::Sub2api
        )
    {
        return Err(super::build::validation(
            "Excel/Basis Points credentials require a Zenith or Sub2API export",
        ));
    }
    let context = AccountExportContext::new(account, exported_at_ms, exported_at)?;
    let mut export_payload = match format {
        AccountExportFormat::Zenith => build_zenith_export(&context),
        AccountExportFormat::Cpa => build_cpa_export(&context, exported_at_ms)?,
        AccountExportFormat::Sub2api => build_sub2api_export(&context),
        AccountExportFormat::Cockpit => build_cockpit_export(&context),
        AccountExportFormat::NineRouter => build_nine_router_export(&context),
        AccountExportFormat::Codex => build_codex_export(&context),
        AccountExportFormat::AxonHub => build_axon_hub_export(&context),
        AccountExportFormat::CodexManager => build_codex_manager_export(&context),
    };
    if format != AccountExportFormat::Codex {
        let metadata = if format == AccountExportFormat::Sub2api {
            export_payload.get_mut("credentials")
        } else {
            Some(&mut export_payload)
        };
        if let Some(metadata) = metadata.and_then(Value::as_object_mut) {
            metadata.insert(
                "client_id".into(),
                account
                    .siwc_registration
                    .as_ref()
                    .map_or(account.oauth_client_kind.client_id(), |r| {
                        r.client_id.as_str()
                    })
                    .into(),
            );
            if format == AccountExportFormat::Zenith {
                metadata.insert(
                    "oauth_client_kind".into(),
                    serde_json::json!(account.oauth_client_kind),
                );
            }
            if let Some(registration) = account.siwc_registration.as_ref() {
                metadata.insert("siwc".into(), serde_json::json!(registration));
            }
            if let Some(headers) = account.basis_points_headers.as_ref() {
                metadata.insert("basis_points_headers".into(), serde_json::json!(headers));
            }
        }
    }
    attach_login_notes(format, &mut export_payload, account);
    Ok(if format == AccountExportFormat::Codex {
        export_payload
    } else {
        strip_nulls(export_payload)
    })
}

fn attach_login_notes(
    format: AccountExportFormat,
    export_payload: &mut Value,
    account: &AccountExportCredential,
) {
    let Some(export_object) = export_payload.as_object_mut() else {
        return;
    };
    if !matches!(
        format,
        AccountExportFormat::Zenith | AccountExportFormat::Sub2api
    ) {
        insert_login_note(export_object, "email", account.email.as_deref());
    }
    let (phone, password, totp) = match format {
        AccountExportFormat::Cockpit => ("phone_number", "account_password", "two_factor_secret"),
        _ => ("phone", "password", "2fa"),
    };
    insert_login_note(export_object, phone, account.phone.as_deref());
    insert_login_note(export_object, password, account.password.as_deref());
    insert_login_note(export_object, totp, account.totp_secret.as_deref());
}

fn insert_login_note(
    export_object: &mut Map<String, Value>,
    note_key: &str,
    note_text: Option<&str>,
) {
    if let Some(note_text) = note_text.filter(|note| !note.is_empty()) {
        export_object.insert(note_key.to_string(), Value::String(note_text.to_string()));
    }
}

fn build_zenith_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    json!({
        "name": account.label,
        "provider": "openai",
        "auth": {
            "type": "oauth",
            "accessToken": (!account.access_token.is_empty()).then_some(&account.access_token),
            "refreshToken": account.refresh_token,
            "idToken": account.id_token,
            "issuedAt": context.issued_at,
            "expiresAt": context.expires_at,
        },
        "identity": {
            "email": account.email,
            "accountId": account.account_id,
            "userId": account.user_id,
            "organizationId": account.organization_id,
        },
        "subscription": {
            "plan": account.plan_type,
            "expiresAt": context.subscription_expires_at,
        },
    })
}

fn build_cpa_export(context: &AccountExportContext<'_>, exported_at_ms: u64) -> Result<Value> {
    let account = context.account;
    let proxy_url = account
        .transfer_proxy_url
        .as_deref()
        .map(crate::normalize_proxy_url)
        .transpose()
        .map_err(validation)?;
    Ok(json!({
        "type": "codex",
        "account_id": account.account_id,
        "chatgpt_account_id": account.account_id,
        "name": account.label,
        "plan_type": account.plan_type,
        "chatgpt_plan_type": account.plan_type,
        "id_token": account.id_token,
        "access_token": account.access_token,
        "refresh_token": account.refresh_token.as_deref().unwrap_or(""),
        "last_refresh": cpa_token_issued_at(account, exported_at_ms),
        error_codes::EXPIRED: context.expires_at,
        "disabled": (!account.enabled).then_some(true),
        "proxy_url": proxy_url,
    }))
}

fn cpa_token_issued_at(account: &AccountExportCredential, exported_at_ms: u64) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct AccessTokenClaims {
        iat: u64,
    }

    let claims =
        crate::accounts::decode_unverified_jwt_payload::<AccessTokenClaims>(&account.access_token)?;
    let issued_at_ms = claims.iat.checked_mul(1_000)?;
    if issued_at_ms == 0
        || issued_at_ms > exported_at_ms
        || account
            .expires_at_ms
            .is_some_and(|expires_at| issued_at_ms >= expires_at)
    {
        return None;
    }
    // Local import time is not the issuance time of the current access token.
    timestamp(issued_at_ms).ok()
}

fn build_sub2api_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    json!({
        "name": account.label,
        "platform": "openai",
        "type": "oauth",
        "credentials": {
            "access_token": account.access_token,
            "expires_at": context.expires_at,
            "refresh_token": account.refresh_token,
            "id_token": account.id_token,
            "email": account.email,
            "chatgpt_account_id": account.account_id,
            "chatgpt_user_id": account.user_id,
            "organization_id": account.organization_id,
            "plan_type": account.plan_type,
            "subscription_expires_at": context.subscription_expires_at,
        },
        "concurrency": 0,
        "priority": account.priority,
    })
}

fn build_cockpit_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    let mut cockpit_payload = json!({
        "type": "codex",
        "id_token": account.id_token,
        "access_token": account.access_token,
        "refresh_token": account.refresh_token.as_deref().unwrap_or(""),
        "account_id": account.account_id,
        "last_refresh": context.exported_at,
        error_codes::EXPIRED: context.expires_at,
    });
    if let Value::Object(cockpit_object) = &mut cockpit_payload {
        cockpit_object.insert(
            "account_name".to_string(),
            Value::String(account.label.clone()),
        );
        let tags = safe_cockpit_tags(account);
        if !tags.is_empty() {
            cockpit_object.insert("tags".to_string(), json!(tags));
        }
    }
    cockpit_payload
}

fn safe_cockpit_tags(account: &AccountExportCredential) -> Vec<&str> {
    let sensitive_values = [
        Some(account.access_token.as_str()),
        account.refresh_token.as_deref(),
        account.id_token.as_deref(),
        account.email.as_deref(),
        account.account_id.as_deref(),
        account.user_id.as_deref(),
        account.organization_id.as_deref(),
    ];
    let (tags, _) = collect_transfer_tags(
        account.tags.iter().map(|tag| Some(tag.as_str())),
        &sensitive_values,
    );
    tags
}

fn build_nine_router_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    json!({
        "accessToken": account.access_token,
        "refreshToken": account.refresh_token,
        "expiresAt": context.expires_at,
        "testStatus": "active",
        "expiresIn": context.expires_in,
        "providerSpecificData": {
            "chatgptAccountId": account.account_id,
            "chatgptUserId": account.user_id,
            "chatgptPlanType": account.plan_type,
        },
        "id": account.account_id,
        "provider": "codex",
        "authType": "oauth",
        "name": account.label,
        "priority": account.priority,
        "isActive": account.enabled,
        "createdAt": context.created_at,
        "updatedAt": context.exported_at,
    })
}

fn build_codex_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    let mut root = object(json!({
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": account.id_token.as_deref().unwrap_or(""),
            "access_token": account.access_token,
            "refresh_token": account.refresh_token.as_deref().unwrap_or(""),
            "account_id": account.account_id.as_deref().unwrap_or(""),
        },
        "last_refresh": context.exported_at,
    }));
    root.insert("OPENAI_API_KEY".to_string(), Value::Null);
    Value::Object(root)
}

fn build_axon_hub_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    json!({
        "auth_mode": "chatgpt",
        "last_refresh": context.issued_at,
        "tokens": {
            "access_token": account.access_token,
            "refresh_token": account.refresh_token,
            "id_token": account.id_token.as_deref().unwrap_or(""),
        },
    })
}

fn build_codex_manager_export(context: &AccountExportContext<'_>) -> Value {
    let account = context.account;
    json!({
        "tokens": {
            "access_token": account.access_token,
            "refresh_token": account.refresh_token.as_deref().unwrap_or(""),
            "id_token": account.id_token.as_deref().unwrap_or(""),
            "account_id": account.account_id,
            "chatgpt_account_id": account.account_id,
        },
        "meta": {
            "label": account.label,
            "chatgpt_account_id": account.account_id,
        },
    })
}
