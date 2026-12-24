use super::formats::ImportProxySource;
use super::source_file::ImportSourceFile;
use super::*;

mod assemble;
mod credentials;
mod external;
mod identity;
mod jwt;
mod present;
mod profile;
mod vocabulary;

use assemble::{AssembleImport, assemble_parsed_item};
use credentials::choose_import_credentials;
use external::{is_nine_router_connection, validate_nine_router_connection};
pub use jwt::chatgpt_token_identity_key;
use jwt::imported_jwt_metadata;
use present::{PresentedImport, present_import_item};
use profile::read_import_profile;

pub(super) fn parse_item(
    import_item_json: &Value,
    ordinal: usize,
    format: ImportFormat,
    source_file: &mut ImportSourceFile<'_>,
    proxy: ImportProxySource,
) -> Result<ParsedItem, ImportIssue> {
    let import_object = import_item_json.as_object().ok_or_else(|| {
        ImportIssue::new(
            ImportIssueCode::UnsupportedValue,
            "import item must be a JSON object",
        )
    })?;
    if import_object
        .get(IMPORT_ERROR_MARKER)
        .is_some_and(Value::is_boolean)
    {
        return Err(ImportIssue::new(
            ImportIssueCode::MalformedJson,
            "import file or line is malformed",
        ));
    }
    let nine_router = is_nine_router_connection(import_object, format);
    if nine_router {
        validate_nine_router_connection(import_object)?;
    }
    let PresentedImport {
        fields,
        tags_value,
        secrets,
        explicit_auth_mode,
    } = present_import_item(import_object, format)?;
    let mut choice = choose_import_credentials(&secrets, explicit_auth_mode)?;
    if nine_router
        && (choice.auth_mode != ImportAuthMode::OAuth
            || secrets
                .oauth_client_kind()
                .is_some_and(|kind| kind != OAuthClientKind::Codex)
            || secrets.basis_points_headers().is_some())
    {
        return Err(ImportIssue::new(
            ImportIssueCode::UnsupportedValue,
            "9Router backup import requires Codex OAuth credentials",
        ));
    }
    let oauth_only = matches!(
        choice.auth_mode,
        ImportAuthMode::OAuth | ImportAuthMode::ImportedToken
    );
    let proxy = match proxy {
        ImportProxySource::Zenith(url) if oauth_only => Some(url),
        ImportProxySource::Zenith(_) => {
            return Err(ImportIssue::new(
                ImportIssueCode::UnsupportedValue,
                "Zenith proxy binding requires an OAuth account",
            ));
        }
        ImportProxySource::Standalone
            if oauth_only
                && matches!(
                    secrets.oauth_client_kind(),
                    None | Some(OAuthClientKind::Codex)
                )
                && secrets.basis_points_headers().is_none()
                && import_object.get("type").and_then(Value::as_str) == Some("codex") =>
        {
            cpa_proxy_url(import_object.get("proxy_url"))?
        }
        _ => None,
    };
    let jwt = imported_jwt_metadata(secrets.id_token(), secrets.access_token());
    if import_object.contains_key("concurrency") {
        choice
            .warnings
            .push(ImportWarning::new(ImportWarningCode::ConcurrencyIgnored));
    }

    let meta = fields.meta;
    let mut profile = read_import_profile(fields, jwt)?;

    if let Some(registration) = secrets.siwc_registration() {
        if !oauth_only {
            return Err(ImportIssue::new(
                ImportIssueCode::AmbiguousCredentials,
                "SIWC registration requires OAuth credentials",
            ));
        }
        profile.account_id = Some(registration.identity_key());
        profile.chatgpt_user_id = Some(registration.subject.clone());
        profile.organization_id = None;
        profile.account_is_fedramp = false;
    }
    assemble_parsed_item(
        AssembleImport {
            ordinal,
            format,
            proxy,
            import_object,
            meta,
            tags_value,
            choice,
            secrets,
            profile,
        },
        source_file,
    )
}

fn cpa_proxy_url(value: Option<&Value>) -> Result<Option<url::Url>, ImportIssue> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let invalid = || {
        ImportIssue::new(
            ImportIssueCode::InvalidProxyUrl,
            "file proxy must use HTTP or HTTPS with an explicit port",
        )
    };
    let raw = value.as_str().ok_or_else(invalid)?.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if !raw.contains("://") {
        return Err(invalid());
    }
    let normalized = crate::normalize_proxy_url(raw).map_err(|_| invalid())?;
    url::Url::parse(&normalized)
        .map(Some)
        .map_err(|_| invalid())
}
