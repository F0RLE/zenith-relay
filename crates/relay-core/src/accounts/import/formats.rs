use super::*;
use crate::strict_json;
use std::borrow::Cow;

mod bundles;
mod lines;

use bundles::{
    is_portable_bundle, is_zenith_bundle, parse_account_container, parse_nine_router_backup,
    parse_portable_bundle, parse_zenith_bundle, wrapped_sub2api_payload,
};
use lines::{parse_json_lines, token_object};

#[derive(Default)]
pub(super) struct InputEntry<'a> {
    pub(super) ordinal: usize,
    pub(super) import_value: Option<Cow<'a, Value>>,
    pub(super) format: Option<ImportFormat>,
    pub(super) proxy: ImportProxySource,
    pub(super) bundle_route: Option<super::super::BundleRouteHint>,
}

impl<'a> InputEntry<'a> {
    fn standalone(ordinal: usize, value: &'a Value) -> Self {
        Self {
            ordinal,
            import_value: Some(token_object(value).map_or(Cow::Borrowed(value), Cow::Owned)),
            proxy: ImportProxySource::Standalone,
            ..Default::default()
        }
    }
}

#[derive(Default)]
pub(super) enum ImportProxySource {
    #[default]
    None,
    Standalone,
    Zenith(url::Url),
}

pub(super) struct ParsedEntries<'a> {
    pub(super) format: ImportFormat,
    pub(super) entries: Vec<InputEntry<'a>>,
    pub(super) warnings: Vec<ImportWarning>,
    pub(super) description: Option<String>,
}

impl<'a> ParsedEntries<'a> {
    fn new(format: ImportFormat, entries: Vec<InputEntry<'a>>) -> Self {
        Self {
            format,
            entries,
            warnings: Vec::new(),
            description: None,
        }
    }
}

pub(super) enum ImportDocument {
    Json(Value),
    JsonLines(Vec<Option<Value>>),
}

impl ImportDocument {
    pub(super) fn read(input: &str) -> Result<Self, ImportError> {
        match strict_json::parse(input) {
            Ok(value) => Ok(Self::Json(value)),
            Err(strict_json::ParseError::DuplicateField) => Err(ImportError::new(
                ImportErrorCode::MalformedJson,
                "import JSON contains duplicate fields",
            )),
            Err(strict_json::ParseError::Invalid) => parse_json_lines(input).map(Self::JsonLines),
        }
    }

    pub(super) fn entries(&self) -> Result<ParsedEntries<'_>, ImportError> {
        match self {
            Self::Json(value) => parse_json_document(value),
            Self::JsonLines(lines) => {
                let entries = lines
                    .iter()
                    .enumerate()
                    .map(|(ordinal, line)| match line {
                        Some(value) => InputEntry::standalone(ordinal, value),
                        None => InputEntry {
                            ordinal,
                            ..Default::default()
                        },
                    })
                    .collect();
                Ok(ParsedEntries::new(ImportFormat::JsonLines, entries))
            }
        }
    }

    pub(super) fn append_to(self, combined: &mut Vec<Value>) -> Result<usize, ImportError> {
        match self {
            Self::Json(value) => {
                let count = parse_json_document(&value)?.entries.len();
                // Keep bundle metadata and local proxy/route indices with their own accounts.
                match value {
                    Value::Array(items) => combined.extend(items),
                    value => combined.push(value),
                }
                Ok(count)
            }
            Self::JsonLines(lines) => {
                let count = lines.len();
                check_item_count(combined.len() + count)?;
                combined.extend(lines.into_iter().map(|line| match line {
                    Some(value) => token_object(&value).unwrap_or(value),
                    None => malformed_import_value(),
                }));
                Ok(count)
            }
        }
    }
}

fn bundle_entries(value: &Value) -> Option<Result<ParsedEntries<'_>, ImportError>> {
    let object = value.as_object()?;
    if is_zenith_bundle(object) {
        Some(parse_zenith_bundle(object))
    } else if let Some(payload) = wrapped_sub2api_payload(object) {
        Some(parse_portable_bundle(payload))
    } else if is_portable_bundle(object) {
        Some(parse_portable_bundle(object))
    } else if let Some(connections) = object.get("providerConnections") {
        Some(parse_nine_router_backup(connections))
    } else if object.get("accounts").is_some_and(Value::is_array) {
        Some(parse_account_container(object))
    } else {
        None
    }
}

fn parse_json_document(json_document: &Value) -> Result<ParsedEntries<'_>, ImportError> {
    ensure_depth(json_document)?;
    if let Some(bundle) = bundle_entries(json_document) {
        return bundle;
    }
    if let Value::Array(array_items) = json_document {
        check_item_count(array_items.len())?;
        let mut entries = Vec::with_capacity(array_items.len());
        let mut warnings = Vec::new();
        for value in array_items {
            if let Some(bundle) = bundle_entries(value) {
                let ParsedEntries {
                    format,
                    entries: inner,
                    warnings: issues,
                    ..
                } = bundle?;
                check_item_count(entries.len() + inner.len())?;
                let base = entries.len();
                for mut entry in inner {
                    if let Some(route) = &mut entry.bundle_route {
                        route.group += base;
                    }
                    entry.ordinal = entries.len();
                    entry.format = Some(format);
                    entries.push(entry);
                }
                warnings.extend(issues);
            } else {
                check_item_count(entries.len() + 1)?;
                entries.push(InputEntry::standalone(entries.len(), value));
            }
        }
        return Ok(ParsedEntries {
            warnings,
            ..ParsedEntries::new(ImportFormat::JsonArray, entries)
        });
    }
    Ok(ParsedEntries::new(
        ImportFormat::JsonObject,
        vec![InputEntry::standalone(0, json_document)],
    ))
}

pub(super) fn malformed_import_value() -> Value {
    serde_json::json!({ IMPORT_ERROR_MARKER: true })
}
