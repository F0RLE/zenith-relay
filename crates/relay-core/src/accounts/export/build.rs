use super::super::{BundleRouteGroup, transfer_routes::route_bindings};
use super::formats;
use super::{
    AccountExportCredential, AccountExportDocument, AccountExportFormat, MAX_ACCOUNT_EXPORT_BYTES,
    MAX_ACCOUNT_EXPORT_DESCRIPTION_CHARS, MAX_METADATA_BYTES, MAX_SECRET_BYTES,
};
use crate::{Error, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};

pub fn build_account_export(
    format: AccountExportFormat,
    accounts: &[AccountExportCredential],
    exported_at_ms: u64,
    description: Option<&str>,
) -> Result<AccountExportDocument> {
    build_account_export_with_routes(format, accounts, exported_at_ms, description, &[])
}

pub fn build_account_export_with_routes(
    format: AccountExportFormat,
    accounts: &[AccountExportCredential],
    exported_at_ms: u64,
    description: Option<&str>,
    routes: &[BundleRouteGroup],
) -> Result<AccountExportDocument> {
    format.validate_count(accounts.len())?;
    if !routes.is_empty()
        && (format != AccountExportFormat::Zenith
            || route_bindings(routes, accounts.len()).is_none())
    {
        return Err(validation("Zenith account route bindings are invalid"));
    }
    if !format.supports_proxy_transfer()
        && accounts
            .iter()
            .any(|account| account.transfer_proxy_url.is_some())
    {
        return Err(validation("proxy transfer requires Zenith or CLIProxyAPI"));
    }
    for account in accounts {
        validate_account(account)?;
    }
    let description = normalize_account_export_description(description)?;
    if description.is_some() && format != AccountExportFormat::Zenith {
        return Err(validation(
            "account export description is only supported by Zenith",
        ));
    }
    let exported_at_value = timestamp_value(exported_at_ms)?;
    let exported_at = exported_at_value.to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut account_exports = accounts
        .iter()
        .map(|account| formats::build_account_export(format, account, exported_at_ms, &exported_at))
        .collect::<Result<Vec<_>>>()?;
    let export_payload = if format == AccountExportFormat::Zenith {
        let mut proxies = Vec::new();
        for (account, entry) in accounts.iter().zip(&mut account_exports) {
            if let Some(url) = &account.transfer_proxy_url {
                let url = crate::normalize_proxy_url(url).map_err(validation)?;
                let index = proxies
                    .iter()
                    .position(|saved| saved == &url)
                    .unwrap_or_else(|| {
                        proxies.push(url);
                        proxies.len() - 1
                    });
                entry["proxyIndex"] = index.into();
                if let Some(hint) = account
                    .transfer_proxy_hint
                    .as_ref()
                    .and_then(super::super::AccountProxyHint::normalized)
                {
                    entry["proxyHint"] = json!(hint);
                }
            }
        }
        strip_nulls(json!({
            "format": "zenith",
            "version": if proxies.is_empty() { 1 } else { 2 },
            "proxies": (!proxies.is_empty()).then_some(proxies),
            "routes": (!routes.is_empty()).then_some(routes),
            "exportedAt": exported_at,
            "description": description,
            "accounts": account_exports,
        }))
    } else if format == AccountExportFormat::Sub2api {
        json!({
            "exported_at": exported_at,
            "proxies": [],
            "accounts": account_exports,
            "type": "sub2api-data",
            "version": 1,
        })
    } else if account_exports.len() == 1 {
        account_exports
            .into_iter()
            .next()
            .expect("one account export exists")
    } else {
        Value::Array(account_exports)
    };
    let mut content = serde_json::to_string_pretty(&export_payload)
        .map_err(|_| validation("account export could not be encoded"))?;
    content.push('\n');
    if content.len() > MAX_ACCOUNT_EXPORT_BYTES {
        return Err(validation("account export exceeds the size limit"));
    }
    let document = AccountExportDocument {
        format,
        // Bindings have already been checked for disjoint, in-range members.
        account_count: accounts.len()
            - routes
                .iter()
                .map(|group| group.members.len() - 1)
                .sum::<usize>(),
        file_name: if format == AccountExportFormat::Zenith {
            "zenith.json".into()
        } else {
            format!(
                "{}-{}.json",
                if accounts.len() == 1 {
                    "account"
                } else {
                    "accounts"
                },
                format.slug()
            )
        },
        content,
    };
    document.validate()?;
    Ok(document)
}
fn validate_account(account: &AccountExportCredential) -> Result<()> {
    if (account.oauth_client_kind == crate::providers::chatgpt::OAuthClientKind::Siwc)
        != account.siwc_registration.is_some()
    {
        return Err(validation(
            "account export SIWC registration is missing or conflicts with its client",
        ));
    }
    if let Some(registration) = &account.siwc_registration {
        registration.validate().map_err(validation)?;
        if account.basis_points_headers.is_some()
            || account.account_id.as_deref() != Some(registration.identity_key().as_str())
            || account.user_id.as_deref() != Some(registration.subject.as_str())
        {
            return Err(validation("account export SIWC identity is inconsistent"));
        }
    }
    validate_text(
        &account.label,
        "account export label",
        MAX_METADATA_BYTES,
        false,
    )?;
    let siwc_identity_only = account
        .siwc_registration
        .as_ref()
        .is_some_and(|registration| {
            registration.allows_identity_only()
                && account.id_token.is_some()
                && account.refresh_token.is_none()
                && account.expires_at_ms.is_none()
        });
    validate_text(
        &account.access_token,
        "account export access token",
        MAX_SECRET_BYTES,
        siwc_identity_only,
    )?;
    for token_text in [
        account.refresh_token.as_deref(),
        account.id_token.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        validate_text(token_text, "account export token", MAX_SECRET_BYTES, false)?;
    }
    for metadata_text in [
        account.email.as_deref(),
        account.account_id.as_deref(),
        account.user_id.as_deref(),
        account.organization_id.as_deref(),
        account.plan_type.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        validate_text(
            metadata_text,
            "account export metadata",
            MAX_METADATA_BYTES,
            false,
        )?;
    }
    for timestamp_ms in [account.issued_at_ms, account.created_at_ms] {
        timestamp(timestamp_ms)?;
    }
    optional_timestamp(account.expires_at_ms)?;
    optional_timestamp(account.subscription_active_until_ms)?;
    Ok(())
}

fn validate_text(
    text_value: &str,
    field_name: &str,
    max_bytes: usize,
    allow_empty: bool,
) -> Result<()> {
    if (!allow_empty && text_value.is_empty())
        || text_value.len() > max_bytes
        || text_value.bytes().any(|byte| byte.is_ascii_control())
    {
        Err(validation(&format!("{field_name} is invalid")))
    } else {
        Ok(())
    }
}

pub(super) fn timestamp(milliseconds: u64) -> Result<String> {
    Ok(timestamp_value(milliseconds)?.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn timestamp_value(milliseconds: u64) -> Result<DateTime<Utc>> {
    let milliseconds = i64::try_from(milliseconds)
        .map_err(|_| validation("account export timestamp is invalid"))?;
    DateTime::<Utc>::from_timestamp_millis(milliseconds)
        .ok_or_else(|| validation("account export timestamp is invalid"))
}

pub fn normalize_account_export_description(description: Option<&str>) -> Result<Option<&str>> {
    let trimmed_description = crate::omit_blank(description);
    if trimmed_description.is_some_and(|description_text| {
        description_text.chars().count() > MAX_ACCOUNT_EXPORT_DESCRIPTION_CHARS
            || description_text
                .chars()
                .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    }) {
        return Err(validation("account export description is invalid"));
    }
    Ok(trimmed_description)
}

pub(super) fn optional_timestamp(milliseconds: Option<u64>) -> Result<Option<String>> {
    milliseconds.map(timestamp).transpose()
}

pub(super) fn strip_nulls(json_value: Value) -> Value {
    match json_value {
        Value::Array(array_values) => {
            Value::Array(array_values.into_iter().map(strip_nulls).collect())
        }
        Value::Object(object_values) => Value::Object(
            object_values
                .into_iter()
                .filter_map(|(key, field_value)| {
                    (!field_value.is_null()).then(|| (key, strip_nulls(field_value)))
                })
                .collect(),
        ),
        other_value => other_value,
    }
}

pub(super) fn object(json_value: Value) -> Map<String, Value> {
    match strip_nulls(json_value) {
        Value::Object(object_values) => object_values,
        _ => unreachable!("static account export value is an object"),
    }
}

pub(super) fn validation(message: &str) -> Error {
    Error::Validation(message.to_string())
}
