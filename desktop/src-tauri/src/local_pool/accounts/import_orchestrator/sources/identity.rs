use super::super::{DEFAULT_OPENAI_SOURCE_URL, ImportItemError, ItemResult};
use crate::local_pool::models::ProviderSourceRecord;
use sha2::{Digest, Sha256};
use url::Url;
use zenith_relay_core::WireApi;
use zenith_relay_core::accounts::ParsedImportItem;
use zenith_relay_core::error_codes;

#[derive(Eq, Hash, PartialEq)]
pub(super) struct SourceIdentity {
    pub(super) base_url: String,
    credential_digest: [u8; 32],
}

impl SourceIdentity {
    pub(super) fn from_import(item: &ParsedImportItem) -> ItemResult<(Self, &str)> {
        let api_key = item.secrets().api_key().ok_or_else(|| {
            ImportItemError::new(error_codes::API_KEY_MISSING, "source API key is missing")
        })?;
        if item.base_url_supplied && item.base_url.is_none() {
            return Err(invalid_base_url());
        }
        let base_url = item
            .base_url
            .as_deref()
            .unwrap_or(DEFAULT_OPENAI_SOURCE_URL);
        Ok((Self::new(base_url, api_key)?, api_key))
    }

    pub(super) fn new(base_url: &str, api_key: &str) -> ItemResult<Self> {
        Ok(Self {
            base_url: canonical_source_base_url(base_url)?,
            credential_digest: Sha256::digest(api_key.as_bytes()).into(),
        })
    }

    pub(super) fn with_base_url(&self, base_url: &str) -> ItemResult<Self> {
        Ok(Self {
            base_url: canonical_source_base_url(base_url)?,
            credential_digest: self.credential_digest,
        })
    }
}

pub(super) fn imported_source_wire_api(
    import_item: &ParsedImportItem,
    existing: Option<&ProviderSourceRecord>,
) -> ItemResult<WireApi> {
    if import_item.protocol_supplied && import_item.protocol.is_none() {
        return Err(ImportItemError::new(
            error_codes::SOURCE_PROTOCOL_INVALID,
            "source protocol is invalid",
        ));
    }
    match import_item.protocol.as_deref() {
        Some("responses") => Ok(WireApi::Responses),
        Some("chat_completions") => Ok(WireApi::ChatCompletions),
        None => Ok(existing.map_or(WireApi::Responses, |source| source.wire_api)),
        _ => Err(ImportItemError::new(
            error_codes::SOURCE_PROTOCOL_INVALID,
            "source protocol is invalid",
        )),
    }
}

fn canonical_source_base_url(source_url: &str) -> ItemResult<String> {
    let mut url = Url::parse(source_url.trim()).map_err(|_| invalid_base_url())?;
    let normalized_path = url.path().trim_end_matches('/').to_string();
    url.set_path(if normalized_path.is_empty() {
        "/"
    } else {
        &normalized_path
    });
    Ok(url.to_string().trim_end_matches('/').to_string())
}

fn invalid_base_url() -> ImportItemError {
    ImportItemError::new(
        error_codes::SOURCE_BASE_URL_INVALID,
        "source base URL is invalid",
    )
}
