use super::formats::{ImportDocument, ParsedEntries};
use super::item::parse_item;
use super::sanitization::{redact_file_name, sha256_hex};
use super::source_file::ImportSourceFile;
use super::{
    ImportAuthMode, ImportError, ImportErrorCode, ImportFormat, ImportIssue, ImportIssueCode,
    ImportPreview, ImportPreviewRow, ImportPreviewStatus, ImportQuotaStatus, MAX_IMPORT_BYTES,
    MAX_IMPORT_ITEMS, MAX_JSON_DEPTH, ParsedImport, ParsedImportItem,
};
use serde_json::Value;
use std::collections::HashSet;

pub fn parse_import(
    input: &str,
    source_file: Option<&str>,
    existing_identity_keys: &[String],
) -> Result<ParsedImport, ImportError> {
    parse_with_source(
        input,
        source_file,
        existing_identity_keys,
        false,
        RowIds::Identity,
    )
    .map(|(parsed, _)| parsed)
}

/// Parse rows with the same redacted basename that will be stored in the snapshot.
pub fn parse_import_for_snapshot(
    input: &str,
    source_file: Option<&str>,
) -> Result<(ParsedImport, Option<String>), ImportError> {
    parse_with_source(input, source_file, &[], true, RowIds::Identity)
}

pub(super) fn parse_with_source(
    input: &str,
    source_file: Option<&str>,
    existing_identity_keys: &[String],
    stabilize_source: bool,
    row_ids: RowIds,
) -> Result<(ParsedImport, Option<String>), ImportError> {
    if input.is_empty() || input.trim().is_empty() {
        return Err(ImportError::new(
            ImportErrorCode::EmptyInput,
            "import content is empty",
        ));
    }
    check_byte_count(input.len())?;
    let mut source_file = ImportSourceFile::new(source_file, stabilize_source)?;
    let document = ImportDocument::read(input)?;
    let mut entries = document.entries()?;
    let mut rows = ImportRows::new(
        entries.format,
        entries.description.take(),
        entries.entries.len(),
        row_ids,
    );
    rows.extend(entries, &mut source_file);
    let mut parsed = rows.finish();
    parsed
        .preview
        .mark_existing_identities(&parsed.items, existing_identity_keys);
    let snapshot_name = if stabilize_source {
        source_file.snapshot_name()?
    } else {
        None
    };
    Ok((parsed, snapshot_name))
}

#[derive(Clone, Copy)]
pub(super) enum RowIds {
    Identity,
    Position,
}

pub(super) struct ImportRows {
    seen: HashSet<String>,
    parsed: ParsedImport,
    row_ids: RowIds,
}

impl ImportRows {
    pub(super) fn new(
        format: ImportFormat,
        description: Option<String>,
        capacity: usize,
        row_ids: RowIds,
    ) -> Self {
        Self {
            seen: HashSet::new(),
            row_ids,
            parsed: ParsedImport {
                preview: ImportPreview {
                    format,
                    description,
                    rows: Vec::with_capacity(capacity),
                    warnings: Vec::new(),
                },
                items: Vec::with_capacity(capacity),
            },
        }
    }

    pub(super) fn len(&self) -> usize {
        self.parsed.preview.rows.len()
    }

    pub(super) fn extend(
        &mut self,
        entries: ParsedEntries<'_>,
        source_file: &mut ImportSourceFile<'_>,
    ) {
        self.parsed.preview.warnings.extend(entries.warnings);
        let rows = &mut self.parsed.preview.rows;
        for input_entry in entries.entries {
            let format = input_entry.format.unwrap_or(entries.format);
            let item = match input_entry.import_value {
                Some(import_value) => parse_item(
                    &import_value,
                    input_entry.ordinal,
                    format,
                    source_file,
                    input_entry.proxy,
                ),
                None => Err(ImportIssue::new(
                    ImportIssueCode::MalformedJson,
                    "malformed JSON or access token line",
                )),
            };
            match item {
                Ok(mut parsed) => {
                    parsed.preview.bundle_route = input_entry.bundle_route.filter(|_| {
                        matches!(
                            parsed.preview.auth_mode,
                            ImportAuthMode::OAuth | ImportAuthMode::ImportedToken
                        )
                    });
                    if matches!(self.row_ids, RowIds::Position) {
                        let item_id = format!("import_{:016x}", input_entry.ordinal);
                        parsed.preview.item_id.clone_from(&item_id);
                        parsed.parsed_item.item_id = item_id;
                    }
                    if matches!(self.row_ids, RowIds::Position)
                        || self.seen.insert(parsed.parsed_item.identity_key.clone())
                    {
                        self.parsed.items.push(parsed.parsed_item);
                    } else {
                        parsed.preview.status = ImportPreviewStatus::Invalid;
                        parsed.preview.item_id = invalid_row_id(
                            input_entry.ordinal,
                            format,
                            source_file.name(),
                            ImportIssueCode::DuplicateItem,
                        );
                        parsed.preview.error = Some(ImportIssue::new(
                            ImportIssueCode::DuplicateItem,
                            "duplicate import item",
                        ));
                        parsed.preview.default_selected = false;
                        parsed.preview.selectable = false;
                    }
                    rows.push(parsed.preview);
                }
                Err(issue) => {
                    rows.push(invalid_row(input_entry.ordinal, format, source_file, issue))
                }
            }
        }
    }

    pub(super) fn finish(self) -> ParsedImport {
        self.parsed
    }
}

impl ImportPreview {
    /// Mark parsed rows using the current inventory without reparsing credentials.
    pub fn mark_existing_identities(
        &mut self,
        items: &[ParsedImportItem],
        identity_keys: &[String],
    ) {
        if identity_keys.is_empty() {
            return;
        }
        let existing: HashSet<_> = identity_keys
            .iter()
            .map(|key| key.trim().to_ascii_lowercase())
            .filter(|key| !key.is_empty())
            .collect();
        for (row, item) in self.rows.iter_mut().filter(|row| row.selectable).zip(items) {
            if row.item_id == item.item_id && existing.contains(item.identity_key.as_str()) {
                row.mark_existing();
            }
        }
    }
}

pub(super) fn check_byte_count(count: usize) -> Result<(), ImportError> {
    if count > MAX_IMPORT_BYTES {
        Err(import_too_large())
    } else {
        Ok(())
    }
}

pub(super) fn import_too_large() -> ImportError {
    ImportError::new(
        ImportErrorCode::InputTooLarge,
        "import content exceeds the size limit",
    )
}

fn invalid_row_id(
    ordinal: usize,
    format: ImportFormat,
    source_file: Option<&str>,
    code: ImportIssueCode,
) -> String {
    let source = source_file.unwrap_or("pasted");
    let seed = format!("{source}:{ordinal}:{format:?}:{code:?}");
    format!("import_{}", &sha256_hex(&seed, None, None)[..16])
}

fn invalid_row(
    ordinal: usize,
    format: ImportFormat,
    source_file: &mut ImportSourceFile<'_>,
    issue: ImportIssue,
) -> ImportPreviewRow {
    let preview_name = source_file.preview_name(redact_file_name);
    ImportPreviewRow {
        item_id: invalid_row_id(ordinal, format, source_file.name(), issue.code),
        bundle_route: None,
        restore_notes: None,
        source_file: preview_name,
        label: format!("Item {}", ordinal + 1),
        identity: "unknown".to_string(),
        auth_mode: ImportAuthMode::Unknown,
        bundle_proxy_endpoint: None,
        oauth_client_kind: None,
        source_name: format_name(format).to_string(),
        quota_status: ImportQuotaStatus::Skipped,
        status: ImportPreviewStatus::Invalid,
        plan: None,
        expires_at: None,
        subscription_expires_at: None,
        error: Some(issue),
        default_selected: false,
        selectable: false,
        existing: false,
        warnings: Vec::new(),
    }
}

pub(in crate::accounts::import) fn json_depth(root: &Value) -> Result<usize, ImportError> {
    let mut deepest = 1;
    let mut stack = vec![(root, 1usize)];
    while let Some((json_value, depth)) = stack.pop() {
        check_depth(depth)?;
        deepest = deepest.max(depth);
        match json_value {
            Value::Array(array_items) => {
                stack.extend(array_items.iter().map(|array_item| (array_item, depth + 1)));
            }
            Value::Object(object_fields) => {
                stack.extend(
                    object_fields
                        .values()
                        .map(|field_value| (field_value, depth + 1)),
                );
            }
            _ => {}
        }
    }
    Ok(deepest)
}

pub(super) fn check_depth(depth: usize) -> Result<(), ImportError> {
    if depth > MAX_JSON_DEPTH {
        Err(ImportError::new(
            ImportErrorCode::JsonTooDeep,
            "import JSON exceeds the nesting limit",
        ))
    } else {
        Ok(())
    }
}

pub(in crate::accounts::import) fn check_item_count(count: usize) -> Result<(), ImportError> {
    if count > MAX_IMPORT_ITEMS {
        Err(ImportError::new(
            ImportErrorCode::TooManyItems,
            "import content exceeds the item limit",
        ))
    } else {
        Ok(())
    }
}

fn format_name(import_format: ImportFormat) -> &'static str {
    match import_format {
        ImportFormat::JsonObject => "json_object",
        ImportFormat::JsonArray => "json_array",
        ImportFormat::JsonLines => "json_lines",
        ImportFormat::PortableAccountBundleV1 => "portable_account_bundle",
        ImportFormat::NineRouterBackup => "nine_router_backup",
        ImportFormat::ZenithV1 | ImportFormat::ZenithV2 => "zenith",
    }
}
