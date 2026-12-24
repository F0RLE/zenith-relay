use super::*;
use crate::strict_json;
use std::borrow::Cow;

mod bundles;
mod lines;

use bundles::{
    is_portable_bundle, is_zenith_bundle, parse_account_container, parse_nine_router_backup,
    parse_portable_bundle, parse_zenith_bundle, wrapped_sub2api_payload,
};
use lines::parse_json_lines;
pub(super) use lines::token_object;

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

    pub(super) fn from_array(array_items: &'a [Value], offset: usize) -> Result<Self, ImportError> {
        check_item_count(array_items.len())?;
        let mut result = Self::new(
            ImportFormat::JsonArray,
            Vec::with_capacity(array_items.len()),
        );
        for value in array_items {
            let base = offset + result.entries.len();
            if let Some(bundle) = bundle_entries(value) {
                let ParsedEntries {
                    format,
                    entries,
                    warnings,
                    ..
                } = bundle?;
                check_item_count(result.entries.len() + entries.len())?;
                for mut entry in entries {
                    if let Some(route) = &mut entry.bundle_route {
                        route.group += base;
                    }
                    entry.ordinal = offset + result.entries.len();
                    entry.format = Some(format);
                    result.entries.push(entry);
                }
                result.warnings.extend(warnings);
            } else {
                check_item_count(result.entries.len() + 1)?;
                result.entries.push(InputEntry::standalone(base, value));
            }
        }
        Ok(result)
    }
}

pub(super) enum ImportDocument {
    Json(Value),
    JsonLines {
        lines: Vec<Option<Value>>,
        depth: usize,
    },
}

impl ImportDocument {
    pub(super) fn read(input: &str) -> Result<Self, ImportError> {
        match strict_json::parse(input) {
            Ok(value) => Ok(Self::Json(value)),
            Err(strict_json::ParseError::DuplicateField) => Err(ImportError::new(
                ImportErrorCode::MalformedJson,
                "import JSON contains duplicate fields",
            )),
            Err(strict_json::ParseError::Invalid) => parse_json_lines(input),
        }
    }

    pub(super) fn entries(&self) -> Result<ParsedEntries<'_>, ImportError> {
        match self {
            Self::Json(value) => parse_json_document(value),
            Self::JsonLines { lines, .. } => {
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
    json_depth(json_document)?;
    if let Some(bundle) = bundle_entries(json_document) {
        return bundle;
    }
    if let Value::Array(array_items) = json_document {
        return ParsedEntries::from_array(array_items, 0);
    }
    Ok(ParsedEntries::new(
        ImportFormat::JsonObject,
        vec![InputEntry::standalone(0, json_document)],
    ))
}
