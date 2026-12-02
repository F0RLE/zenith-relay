use super::super::*;
use crate::providers::chatgpt::connector::oauth::CODEX_OAUTH_ISSUER;

pub(super) fn is_nine_router_connection(row: &Map<String, Value>, format: ImportFormat) -> bool {
    format == ImportFormat::NineRouterBackup
        || (!format.is_zenith()
            && row.contains_key("provider")
            && row.contains_key("authType")
            && (row.get("provider").and_then(Value::as_str) == Some("codex")
                || row.contains_key("providerSpecificData")
                || row.contains_key("isActive")))
}

pub(super) fn validate_nine_router_connection(row: &Map<String, Value>) -> Result<(), ImportIssue> {
    if row.get("provider").and_then(Value::as_str) == Some("codex")
        && row.get("authType").and_then(Value::as_str) == Some("oauth")
    {
        Ok(())
    } else {
        Err(ImportIssue::new(
            ImportIssueCode::UnsupportedValue,
            "9Router import supports only Codex OAuth connections",
        ))
    }
}

pub(super) fn ignore_inactive_cpa_siwc(
    row: &Map<String, Value>,
    format: ImportFormat,
) -> Result<bool, ImportIssue> {
    if format.is_zenith() || row.get("type").and_then(Value::as_str) != Some("codex") {
        return Ok(false);
    }
    match row.get("use_siwc").and_then(Value::as_bool) {
        Some(false) => Ok(true),
        None if !row.contains_key("use_siwc") && row.get("siwc").is_none_or(Value::is_null) => {
            Ok(false)
        }
        _ => Err(ImportIssue::new(
            ImportIssueCode::SiwcSignInRequired,
            "sign in with SIWC again; this file does not contain a Relay SIWC registration",
        )),
    }
}

pub(super) fn codex_provenance_client(
    tokens: Option<&Map<String, Value>>,
) -> Result<Option<OAuthClientKind>, ImportIssue> {
    let Some(provenance) = tokens
        .and_then(|tokens| tokens.get("oauth_provenance"))
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    let issuer = provenance.get("issuer").and_then(Value::as_str);
    let client = provenance.get("client_id").and_then(Value::as_str);
    issuer
        .filter(|issuer| issuer.trim_end_matches('/') == CODEX_OAUTH_ISSUER)
        .and_then(|_| client.and_then(OAuthClientKind::from_client_id))
        .map(Some)
        .ok_or_else(|| {
            ImportIssue::new(
                ImportIssueCode::UnsupportedValue,
                "imported OAuth issuer or issuing client is unsupported",
            )
        })
}
