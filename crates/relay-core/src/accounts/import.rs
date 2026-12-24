use super::login_notes::{AccountLoginNotes, validated_login_email};
use super::normalize_account_export_description;
use crate::providers::chatgpt::{BasisPointsCapturedHeaders, OAuthClientKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
#[cfg(test)]
use std::collections::HashSet;
use std::{collections::BTreeSet, fmt};

mod batch;
mod formats;
mod item;
mod parse;
mod sanitization;
mod selection;
mod source_file;

pub use selection::normalize_selected_item_ids;

pub const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IMPORT_ITEMS: usize = 1_024;
pub const MAX_JSON_DEPTH: usize = 32;
pub(in crate::accounts::import) const MAX_RAW_TOKEN_BYTES: usize = 64 * 1024;
const IMPORT_ERROR_MARKER: &str = "__zenith_import_error";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    JsonObject,
    JsonArray,
    JsonLines,
    PortableAccountBundleV1,
    NineRouterBackup,
    ZenithV1,
    ZenithV2,
}

impl ImportFormat {
    pub(super) fn is_zenith(self) -> bool {
        matches!(self, Self::ZenithV1 | Self::ZenithV2)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportAuthMode {
    OAuth,
    AgentIdentity,
    ApiKey,
    ImportedToken,
    Unknown,
}

impl ImportAuthMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::AgentIdentity => "agent_identity",
            Self::ApiKey => "api_key",
            Self::ImportedToken => "imported_token",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportPreviewStatus {
    Ready,
    Existing,
    QuotaFailed,
    Invalid,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportQuotaStatus {
    Skipped,
    Success,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportWarningCode {
    AccessTokenOnly,
    ConcurrencyIgnored,
    InvalidMetadataIgnored,
    ProxiesIgnored,
    RefreshExchangeRequired,
    UnusedCredentialsIgnored,
    UnknownAuthMode,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportWarning {
    pub code: ImportWarningCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

impl ImportWarning {
    fn new(code: ImportWarningCode) -> Self {
        Self { code, count: None }
    }

    fn count(code: ImportWarningCode, count: usize) -> Self {
        Self {
            code,
            count: Some(count),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportIssueCode {
    AmbiguousCredentials,
    BasisPointsFreeAccountUnsupported,
    DuplicateItem,
    InvalidCredentials,
    InvalidProxyUrl,
    MalformedJson,
    MissingCredentials,
    QuotaProbeFailed,
    RefreshExchangeFailed,
    SiwcSignInRequired,
    UnsupportedValue,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportIssue {
    pub code: ImportIssueCode,
    pub message: String,
}

impl ImportIssue {
    fn new(code: ImportIssueCode, message: &'static str) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportErrorCode {
    EmptyInput,
    InputTooLarge,
    InvalidSourceFile,
    JsonTooDeep,
    MalformedJson,
    TooManyItems,
    UnsupportedBundleVersion,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportError {
    pub code: ImportErrorCode,
    pub message: String,
}

impl ImportError {
    fn new(code: ImportErrorCode, message: &'static str) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ImportError {}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreviewRow {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_route: Option<super::BundleRouteHint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_notes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_proxy_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    pub label: String,
    pub identity: String,
    pub auth_mode: ImportAuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_kind: Option<OAuthClientKind>,
    pub source_name: String,
    pub quota_status: ImportQuotaStatus,
    pub status: ImportPreviewStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription_expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ImportIssue>,
    pub default_selected: bool,
    pub selectable: bool,
    pub existing: bool,
    pub warnings: Vec<ImportWarning>,
}

impl ImportPreviewRow {
    pub fn mark_existing(&mut self) {
        self.status = ImportPreviewStatus::Existing;
        self.default_selected = false;
        self.existing = true;
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub format: ImportFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub rows: Vec<ImportPreviewRow>,
    pub warnings: Vec<ImportWarning>,
}

pub struct RedactedValue(String);

impl RedactedValue {
    fn new(secret_text: impl Into<String>) -> Self {
        Self(secret_text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[redacted]")
    }
}

#[derive(Default)]
pub struct ImportSecretMaterial {
    access_token: Option<RedactedValue>,
    refresh_token: Option<RedactedValue>,
    id_token: Option<RedactedValue>,
    api_key: Option<RedactedValue>,
    agent_private_key: Option<RedactedValue>,
    agent_runtime_id: Option<RedactedValue>,
    agent_task_id: Option<RedactedValue>,
    basis_points_headers: Option<BasisPointsCapturedHeaders>,
    oauth_client_kind: Option<OAuthClientKind>,
    siwc_registration: Option<crate::providers::chatgpt::SiwcRegistration>,
    siwc_issued_at_ms: Option<u64>,
}

impl ImportSecretMaterial {
    pub fn access_token(&self) -> Option<&str> {
        self.access_token.as_ref().map(RedactedValue::expose)
    }

    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_ref().map(RedactedValue::expose)
    }

    pub fn id_token(&self) -> Option<&str> {
        self.id_token.as_ref().map(RedactedValue::expose)
    }

    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_ref().map(RedactedValue::expose)
    }

    pub fn agent_private_key(&self) -> Option<&str> {
        self.agent_private_key.as_ref().map(RedactedValue::expose)
    }

    pub fn agent_runtime_id(&self) -> Option<&str> {
        self.agent_runtime_id.as_ref().map(RedactedValue::expose)
    }

    pub fn agent_task_id(&self) -> Option<&str> {
        self.agent_task_id.as_ref().map(RedactedValue::expose)
    }

    pub fn basis_points_headers(&self) -> Option<&BasisPointsCapturedHeaders> {
        self.basis_points_headers.as_ref()
    }

    pub fn oauth_client_kind(&self) -> Option<OAuthClientKind> {
        self.oauth_client_kind
    }

    pub fn siwc_registration(&self) -> Option<&crate::providers::chatgpt::SiwcRegistration> {
        self.siwc_registration.as_ref()
    }

    /// File metadata for the inactive grant, not evidence of a new sign-in.
    pub fn siwc_issued_at_ms(&self) -> Option<u64> {
        self.siwc_issued_at_ms
    }
}

impl fmt::Debug for ImportSecretMaterial {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ImportSecretMaterial")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[redacted]"),
            )
            .field("id_token", &self.id_token.as_ref().map(|_| "[redacted]"))
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field(
                "agent_private_key",
                &self.agent_private_key.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "agent_runtime_id",
                &self.agent_runtime_id.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "agent_task_id",
                &self.agent_task_id.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "basis_points_headers",
                &self.basis_points_headers.as_ref().map(|_| "[redacted]"),
            )
            .field("oauth_client_kind", &self.oauth_client_kind)
            .finish()
    }
}

pub struct ParsedImportItem {
    pub item_id: String,
    pub identity_key: String,
    pub label: String,
    pub account_id: Option<String>,
    pub chatgpt_user_id: Option<String>,
    pub organization_id: Option<String>,
    pub base_url: Option<String>,
    pub base_url_supplied: bool,
    pub protocol: Option<String>,
    pub protocol_supplied: bool,
    pub priority: Option<i32>,
    pub expires_at_ms: Option<u64>,
    pub account_is_fedramp: bool,
    /// Safe, non-secret labels imported from a portable account format.
    pub tags: BTreeSet<String>,
    pub bundle_proxy_hint: Option<super::AccountProxyHint>,
    source_format: ImportFormat,
    login_notes: AccountLoginNotes<String>,
    email_in_document: bool,
    bundle_proxy_url: Option<RedactedValue>,
    secrets: ImportSecretMaterial,
}

impl ParsedImportItem {
    pub fn source_format(&self) -> ImportFormat {
        self.source_format
    }

    pub fn bundle_proxy_url(&self) -> Option<&str> {
        self.bundle_proxy_url.as_ref().map(RedactedValue::expose)
    }

    pub fn discard_bundle_proxy(&mut self) {
        self.bundle_proxy_url = None;
    }

    pub fn email(&self) -> Option<&str> {
        self.login_notes.email.as_deref()
    }

    pub fn phone(&self) -> Option<&str> {
        self.login_notes.phone.as_deref()
    }

    pub fn password(&self) -> Option<&str> {
        self.login_notes.password.as_deref()
    }

    pub fn totp_secret(&self) -> Option<&str> {
        self.login_notes.totp_secret.as_deref()
    }

    /// Read explicit file notes without turning OAuth identity claims into notes.
    pub fn file_login_notes(&self) -> AccountLoginNotes<&str> {
        let mut notes = self.login_notes.as_deref();
        notes.email = notes
            .email
            .filter(|_| self.email_in_document)
            .and_then(validated_login_email);
        notes
    }

    /// Fill missing notes once the caller has matched the import to the saved grant.
    pub fn restorable_login_notes<'a>(
        &'a self,
        saved: AccountLoginNotes<&'a str>,
    ) -> Option<AccountLoginNotes<&'a str>> {
        let imported = self.login_notes.as_deref();
        let merged = AccountLoginNotes {
            email: saved
                .email
                .or_else(|| imported.email.and_then(validated_login_email)),
            email_link: saved.email_link,
            phone: saved.phone.or(imported.phone),
            password: saved.password.or(imported.password),
            totp_secret: saved.totp_secret.or(imported.totp_secret),
        };
        (merged != saved).then_some(merged)
    }

    pub fn secrets(&self) -> &ImportSecretMaterial {
        &self.secrets
    }
}

impl fmt::Debug for ParsedImportItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("ParsedImportItem");
        debug
            .field("item_id", &self.item_id)
            .field("identity_key", &self.identity_key)
            .field("label", &self.label)
            .field("account_id", &self.account_id)
            .field("chatgpt_user_id", &self.chatgpt_user_id)
            .field("organization_id", &self.organization_id)
            .field("base_url", &self.base_url)
            .field("base_url_supplied", &self.base_url_supplied)
            .field("protocol", &self.protocol)
            .field("protocol_supplied", &self.protocol_supplied)
            .field("priority", &self.priority)
            .field("expires_at_ms", &self.expires_at_ms)
            .field("account_is_fedramp", &self.account_is_fedramp)
            .field("tag_count", &self.tags.len());
        self.login_notes.debug_fields(&mut debug);
        debug.field("secrets", &self.secrets).finish()
    }
}

pub struct ParsedImport {
    pub preview: ImportPreview,
    pub items: Vec<ParsedImportItem>,
}

impl fmt::Debug for ParsedImport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ParsedImport")
            .field("preview", &self.preview)
            .field("item_count", &self.items.len())
            .finish()
    }
}

pub(super) struct ParsedItem {
    pub(super) preview: ImportPreviewRow,
    pub(super) parsed_item: ParsedImportItem,
}
pub use batch::{
    parse_import_candidates, parse_import_documents, parse_import_documents_for_snapshot,
};
pub use item::chatgpt_token_identity_key;
pub(in crate::accounts::import) use parse::{check_item_count, json_depth};
pub use parse::{parse_import, parse_import_for_snapshot};

#[cfg(test)]
mod tests;
