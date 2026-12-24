mod email_code;
mod export;
pub mod handoff;
mod import;
mod jwt;
pub mod linked_quota;
mod login_notes;
pub mod management;
mod proxy_hint;
mod quota_state;
mod record;
pub mod removal;
mod routes;
pub(crate) mod routing;
mod secrets;
mod token_authority;
mod token_material;
mod token_version;
mod transfer_routes;
mod transfer_tags;

pub use secrets::{SecretBackend, SecretBackendError};

/// Upper bound for a user-entered account purchase cost in micro-USD.
/// This is presentation metadata used only for the payback ratio.
pub const MAX_PURCHASE_COST_MICRO_USD: u64 = 1_000_000_000_000;

/// Bounds for optional account tags in transfers.
/// Tags are user metadata, not routing credentials; bounding them keeps a
/// malformed import from expanding a prepared snapshot.
pub const MAX_ACCOUNT_TAGS: usize = 32;
pub const MAX_ACCOUNT_TAG_CHARS: usize = 64;
pub const MAX_ACCOUNT_TAG_BYTES: usize = 2_048;

pub use email_code::{
    AccountEmailCode, DEFAULT_EMAIL_CODE_LINK_TEMPLATE, EmailCodeError, email_code_link,
    email_code_link_with_template, fetch_email_code, fetch_email_code_for_email, parse_email_code,
};
pub use export::{
    AccountExportCredential, AccountExportDocument, AccountExportFormat, AccountExportRequest,
    MAX_ACCOUNT_EXPORT_BYTES, MAX_ACCOUNT_EXPORT_DESCRIPTION_CHARS, MAX_ACCOUNT_EXPORT_ITEMS,
    build_account_export, build_account_export_with_routes, normalize_account_export_description,
};
pub use import::{
    ImportAuthMode, ImportError, ImportErrorCode, ImportFormat, ImportIssue, ImportIssueCode,
    ImportPreview, ImportPreviewRow, ImportPreviewStatus, ImportQuotaStatus, ImportSecretMaterial,
    ImportWarning, ImportWarningCode, MAX_IMPORT_BYTES, MAX_IMPORT_ITEMS, MAX_JSON_DEPTH,
    ParsedImport, ParsedImportItem, chatgpt_token_identity_key, normalize_selected_item_ids,
    parse_import, parse_import_candidates, parse_import_documents,
    parse_import_documents_for_snapshot, parse_import_for_snapshot,
};
pub use jwt::decode_unverified_jwt_payload;
pub use login_notes::{
    AccountLoginNotes, mask_account_email, normalize_login_email, normalize_login_email_link,
    normalize_login_password, normalize_login_phone, normalize_login_totp_secret,
};
pub use proxy_hint::{AccountProxyHint, normalize_country_code};
pub use quota_state::{AccountQuotaOutcome, AccountQuotaUpdate, reduce_account_quota};
pub use record::{
    AccountAccessState, AccountAuthMode, AccountAuthState, AccountHealthState, AccountIdentity,
    AccountRecord, AccountUsageObservation, AccountUsageState, AccountUsageUpdate,
    ProviderAccountFailure, ReauthReason, apply_model_discovery_failure,
    automatic_quota_monitoring_eligible, clear_false_upstream_block, provider_account_failure,
    recover_model_discovery_state, reduce_account_usage, repair_model_discovery_block,
};
pub(crate) use routes::RouteHints;
pub use routes::{
    AccountRouteGroup, AccountRouteIdentity, AccountRouteMethod, AccountRouteScope, FreshCardLogin,
    associate_account_route_groups, detach_account_route, select_account_route_group,
    validate_account_route_connection, validate_account_route_groups,
    validate_account_route_principals,
};
pub use routing::AccountHealthRecovery;
pub use token_authority::{
    AccountAuthorizationSnapshot, PrepareStatus, PreparedToken, RenewalGuard, RenewalMonitor,
    RenewalOrigin, RenewalStage, TokenAuthority, TokenAuthorityError, TokenDispatchRevision,
    TokenDispatchRevisionGuard, TokenPersistenceAdapter, TokenPersistenceFailure,
    TokenPreparationFailure, TokenRefresh, TokenRefreshAdapter, TokenRefreshFailure,
    TokenRefreshFailureKind, TokenRefreshStage, TokenRenewal, TokenSet,
};
pub(crate) use token_material::TokenMaterial;
pub use token_material::{TOKEN_REFRESH_SKEW_MS, access_token_is_usable};
pub use token_version::TokenVersion;
pub use transfer_routes::{BundleRouteGroup, BundleRouteHint};
