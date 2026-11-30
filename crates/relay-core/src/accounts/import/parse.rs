use super::formats::{ImportDocument, ParsedEntries, malformed_import_value};
use super::item::parse_item;
use super::sanitization::{redact_file_name, sha256_hex};
use super::{
    ImportAuthMode, ImportError, ImportErrorCode, ImportFormat, ImportIssue, ImportIssueCode,
    ImportPreview, ImportPreviewRow, ImportPreviewStatus, ImportQuotaStatus, MAX_IMPORT_BYTES,
    MAX_IMPORT_ITEMS, MAX_JSON_DEPTH, ParsedImport,
};
use serde_json::Value;
use std::collections::HashSet;

pub fn parse_import(
    input: &str,
    source_file: Option<&str>,
    existing_identity_keys: &[String],
) -> Result<ParsedImport, ImportError> {
    if input.is_empty() || input.trim().is_empty() {
        return Err(ImportError::new(
            ImportErrorCode::EmptyInput,
            "import content is empty",
        ));
    }
    check_byte_count(input.len())?;
    let source_file = validate_source_file(source_file)?;
    let document = ImportDocument::read(input)?;
    let ParsedEntries {
        format,
        entries: input_entries,
        warnings,
        description,
    } = document.entries()?;

    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(input_entries.len());
    let mut parsed_items = Vec::with_capacity(input_entries.len());

    for input_entry in input_entries {
        let format = input_entry.format.unwrap_or(format);
        match input_entry.import_value {
            Some(import_value) => {
                match parse_item(
                    &import_value,
                    input_entry.ordinal,
                    format,
                    source_file.as_deref(),
                    input_entry.proxy,
                ) {
                    Ok(mut parsed) => {
                        parsed.preview.bundle_route = input_entry.bundle_route.filter(|_| {
                            matches!(
                                parsed.preview.auth_mode,
                                ImportAuthMode::OAuth | ImportAuthMode::ImportedToken
                            )
                        });
                        if !seen.insert(parsed.parsed_item.identity_key.clone()) {
                            parsed.preview.status = ImportPreviewStatus::Invalid;
                            parsed.preview.item_id = invalid_row_id(
                                input_entry.ordinal,
                                format,
                                source_file.as_deref(),
                                ImportIssueCode::DuplicateItem,
                            );
                            parsed.preview.error = Some(ImportIssue::new(
                                ImportIssueCode::DuplicateItem,
                                "duplicate import item",
                            ));
                            parsed.preview.default_selected = false;
                            parsed.preview.selectable = false;
                            rows.push(parsed.preview);
                            continue;
                        }
                        rows.push(parsed.preview);
                        parsed_items.push(parsed.parsed_item);
                    }
                    Err(issue) => rows.push(invalid_row(
                        input_entry.ordinal,
                        format,
                        source_file.as_deref(),
                        issue,
                    )),
                }
            }
            None => rows.push(invalid_row(
                input_entry.ordinal,
                format,
                source_file.as_deref(),
                ImportIssue::new(
                    ImportIssueCode::MalformedJson,
                    "malformed JSON or access token line",
                ),
            )),
        }
    }

    let mut parsed = ParsedImport {
        preview: ImportPreview {
            format,
            description,
            rows,
            warnings,
        },
        items: parsed_items,
    };
    parsed.mark_existing_identities(existing_identity_keys);
    Ok(parsed)
}

impl ParsedImport {
    /// Apply inventory to parsed rows after the inventory-independent preview
    /// has been saved or verified. The credential document is not reparsed.
    pub fn mark_existing_identities(&mut self, identity_keys: &[String]) {
        if identity_keys.is_empty() {
            return;
        }
        let existing: HashSet<_> = identity_keys
            .iter()
            .map(|key| key.trim().to_ascii_lowercase())
            .filter(|key| !key.is_empty())
            .collect();
        for (row, item) in self
            .preview
            .rows
            .iter_mut()
            .filter(|row| row.selectable)
            .zip(&self.items)
        {
            if row.item_id == item.item_id && existing.contains(item.identity_key.as_str()) {
                row.mark_existing();
            }
        }
    }
}

pub fn combine_import_documents(documents: &[String]) -> Result<String, ImportError> {
    if documents.is_empty() {
        return Err(ImportError::new(
            ImportErrorCode::EmptyInput,
            "import content is empty",
        ));
    }

    let mut total_bytes = 0usize;
    let mut import_values = Vec::new();
    let mut total_items = 0;
    for document in documents {
        total_bytes = total_bytes.saturating_add(document.len());
        check_byte_count(total_bytes)?;
        total_items += match ImportDocument::read(document)
            .and_then(|document| document.append_to(&mut import_values))
        {
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.code,
                    ImportErrorCode::EmptyInput | ImportErrorCode::MalformedJson
                ) =>
            {
                import_values.push(malformed_import_value());
                1
            }
            Err(error) => return Err(error),
        };
        check_item_count(total_items)?;
    }

    let combined = serde_json::to_string(&import_values).map_err(|_| {
        ImportError::new(
            ImportErrorCode::MalformedJson,
            "failed to combine import documents",
        )
    })?;
    check_byte_count(combined.len())?;
    Ok(combined)
}

fn check_byte_count(count: usize) -> Result<(), ImportError> {
    if count > MAX_IMPORT_BYTES {
        Err(ImportError::new(
            ImportErrorCode::InputTooLarge,
            "import content exceeds the size limit",
        ))
    } else {
        Ok(())
    }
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
    source_file: Option<&str>,
    issue: ImportIssue,
) -> ImportPreviewRow {
    ImportPreviewRow {
        item_id: invalid_row_id(ordinal, format, source_file, issue.code),
        bundle_route: None,
        restore_notes: None,
        source_file: source_file.map(redact_file_name),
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

fn validate_source_file(source_file: Option<&str>) -> Result<Option<String>, ImportError> {
    let Some(source_file) = source_file else {
        return Ok(None);
    };
    let source_file = source_file.trim();
    if source_file.is_empty()
        || source_file.len() > 128
        || source_file == "."
        || source_file == ".."
        || source_file.contains(['/', '\\'])
        || source_file.chars().any(char::is_control)
    {
        return Err(ImportError::new(
            ImportErrorCode::InvalidSourceFile,
            "source file name is unsafe",
        ));
    }
    Ok(Some(source_file.to_string()))
}

pub(in crate::accounts::import) fn ensure_depth(root: &Value) -> Result<(), ImportError> {
    let mut stack = vec![(root, 1usize)];
    while let Some((json_value, depth)) = stack.pop() {
        if depth > MAX_JSON_DEPTH {
            return Err(ImportError::new(
                ImportErrorCode::JsonTooDeep,
                "import JSON exceeds the nesting limit",
            ));
        }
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
    Ok(())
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
