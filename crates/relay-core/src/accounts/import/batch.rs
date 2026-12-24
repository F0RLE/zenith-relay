use super::formats::{ImportDocument, ParsedEntries, token_object};
use super::parse::{
    ImportRows, RowIds, check_byte_count, check_depth, import_too_large, parse_with_source,
};
use super::source_file::ImportSourceFile;
use super::{
    IMPORT_ERROR_MARKER, ImportError, ImportErrorCode, ImportFormat, MAX_IMPORT_BYTES,
    ParsedImport, check_item_count, json_depth,
};
use serde::{Serializer, ser::SerializeSeq};
use serde_json::Value;
use std::io::{self, Write};

pub fn parse_import_documents(documents: &[String]) -> Result<ParsedImport, ImportError> {
    parse_documents(documents, None, RowIds::Identity)
}

/// Assign per-file-batch row IDs so the caller can admit formats and deduplicate
/// using its own connection identity, independent of the Desktop import key.
pub fn parse_import_candidates(documents: &[String]) -> Result<ParsedImport, ImportError> {
    parse_documents(documents, None, RowIds::Position)
}

/// Return the parsed batch and the document to retain in the protected snapshot.
pub fn parse_import_documents_for_snapshot(
    documents: &[String],
) -> Result<(ParsedImport, String), ImportError> {
    let mut content = Vec::new();
    let parsed = parse_documents(documents, Some(&mut content), RowIds::Identity)?;
    let content = String::from_utf8(content).map_err(|_| encode_error())?;
    Ok((parsed, content))
}

fn parse_documents(
    documents: &[String],
    content: Option<&mut Vec<u8>>,
    row_ids: RowIds,
) -> Result<ParsedImport, ImportError> {
    match documents {
        [] => {
            return Err(ImportError::new(
                ImportErrorCode::EmptyInput,
                "import content is empty",
            ));
        }
        [document] => {
            let (parsed, _) = parse_with_source(document, None, &[], false, row_ids)?;
            if let Some(content) = content {
                content.extend_from_slice(document.as_bytes());
            }
            return Ok(parsed);
        }
        _ => {}
    }

    let malformed = BatchFile::malformed();
    let mut rows = ImportRows::new(
        ImportFormat::JsonArray,
        None,
        documents.len().min(64),
        row_ids,
    );
    let mut source = ImportSourceFile::new(None, false)?;
    let writer = BatchWriter {
        bytes_written: 0,
        content,
    };
    let mut serializer = serde_json::Serializer::new(writer);
    let mut snapshot = serializer.serialize_seq(None).map_err(encoding_error)?;
    let mut total_bytes = 0usize;
    let mut preflight_items = 0;
    let mut array_items = 0;
    for document in documents {
        total_bytes = total_bytes.saturating_add(document.len());
        check_byte_count(total_bytes)?;

        let file = BatchFile::read(document)?;
        let (file, entries) = match ParsedEntries::from_array(&file.values, rows.len()) {
            Ok(entries) => (&file, entries),
            Err(error) if !file.json_lines && is_malformed(&error) => (
                &malformed,
                ParsedEntries::from_array(&malformed.values, rows.len())?,
            ),
            Err(error) => return Err(error),
        };

        check_depth(file.depth)?;
        // JSONL lines count before bundle expansion, too.
        preflight_items += if file.json_lines {
            file.values.len()
        } else {
            entries.entries.len()
        };
        array_items += file.values.len();
        check_item_count(preflight_items)?;
        check_item_count(array_items)?;
        check_item_count(rows.len() + entries.entries.len())?;

        for value in &file.values {
            snapshot.serialize_element(value).map_err(encoding_error)?;
        }
        rows.extend(entries, &mut source);
    }

    snapshot.end().map_err(encoding_error)?;
    Ok(rows.finish())
}

struct BatchFile {
    values: Vec<Value>,
    depth: usize,
    json_lines: bool,
}

impl BatchFile {
    fn read(input: &str) -> Result<Self, ImportError> {
        match ImportDocument::read(input) {
            Ok(ImportDocument::Json(value)) => {
                let depth = json_depth(&value)?;
                let (values, depth) = match value {
                    Value::Array(values) => (values, depth),
                    value => (vec![value], depth + 1),
                };
                Ok(Self {
                    values,
                    depth,
                    json_lines: false,
                })
            }
            Ok(ImportDocument::JsonLines { lines, depth }) => Ok(Self {
                values: lines
                    .into_iter()
                    .map(|line| match line {
                        Some(value) => token_object(&value).unwrap_or(value),
                        None => malformed_import_value(),
                    })
                    .collect(),
                depth: depth + 1,
                json_lines: true,
            }),
            Err(error) if is_malformed(&error) => Ok(Self::malformed()),
            Err(error) => Err(error),
        }
    }

    fn malformed() -> Self {
        Self {
            values: vec![malformed_import_value()],
            depth: 3,
            json_lines: false,
        }
    }
}

fn malformed_import_value() -> Value {
    serde_json::json!({ IMPORT_ERROR_MARKER: true })
}

fn is_malformed(error: &ImportError) -> bool {
    matches!(
        error.code,
        ImportErrorCode::EmptyInput | ImportErrorCode::MalformedJson
    )
}

fn encoding_error(error: serde_json::Error) -> ImportError {
    if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
        import_too_large()
    } else {
        encode_error()
    }
}

fn encode_error() -> ImportError {
    ImportError::new(
        ImportErrorCode::MalformedJson,
        "failed to encode import documents",
    )
}

struct BatchWriter<'a> {
    bytes_written: usize,
    content: Option<&'a mut Vec<u8>>,
}

impl Write for BatchWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_IMPORT_BYTES - self.bytes_written {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.bytes_written += bytes.len();
        if let Some(content) = &mut self.content {
            content.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
