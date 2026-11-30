use super::*;

const PDF_DATA_PREFIX: &str = "data:application/pdf;base64,";

pub(in crate::protocol::adapter::translation::decode) enum PdfSource<'a> {
    Inline(&'a str),
    Url(&'a str),
}

pub(super) fn optional_text<'a>(fields: &'a Value, key: &str) -> AdapterResult<Option<&'a str>> {
    fields
        .get(key)
        .filter(|value| !value.is_null())
        .map(|_| required_text(fields, key))
        .transpose()
}

pub(super) fn decode(part: &Value, protocol: WireApi) -> AdapterResult<Block> {
    match (protocol, required_text(part, "type")?) {
        (WireApi::Responses, "input_file") => {
            checked(
                part,
                &[
                    "type",
                    "file_data",
                    "file_url",
                    "file_id",
                    "filename",
                    "detail",
                ],
            )?;
            if part.get("file_id").is_some_and(|value| !value.is_null()) {
                return Err(AdapterError::parameter_unsupported_for("input.file_id"));
            }
            let data = optional_text(part, "file_data")?;
            let url = optional_text(part, "file_url")?;
            let source = match (data, url) {
                (Some(data), None) => inline_data_url(data)?,
                (None, Some(url)) => PdfSource::Url(url),
                _ => return Err(AdapterError::invalid_request()),
            };
            let detail = optional_text(part, "detail")?;
            if detail.is_some_and(|detail| !matches!(detail, "auto" | "low" | "high")) {
                return Err(AdapterError::invalid_request().with_parameter("document.detail"));
            }
            document(
                source,
                optional_text(part, "filename")?.map(str::to_owned),
                detail.map(str::to_owned),
            )
        }
        (WireApi::ChatCompletions, "file") => {
            checked(part, &["type", "file"])?;
            let file = part.get("file").ok_or_else(AdapterError::invalid_request)?;
            checked(file, &["file_data", "file_id", "filename"])?;
            if file.get("file_id").is_some_and(|value| !value.is_null()) {
                return Err(AdapterError::parameter_unsupported_for("input.file_id"));
            }
            document(
                inline_data_url(required_text(file, "file_data")?)?,
                optional_text(file, "filename")?.map(str::to_owned),
                None,
            )
        }
        (WireApi::Messages, "document") => {
            super::super::super::options::messages_fields(
                part,
                &["type", "source", "title", "context", "citations"],
            )?;
            if part.get("context").is_some_and(|value| !value.is_null()) {
                return Err(AdapterError::parameter_unsupported_for("document.context"));
            }
            if let Some(citations) = part.get("citations").filter(|value| !value.is_null()) {
                checked(citations, &["enabled"])?;
                if super::super::super::optional_bool(citations, "enabled")? == Some(true) {
                    return Err(AdapterError::parameter_unsupported_for(
                        "document.citations",
                    ));
                }
            }
            let source = part
                .get("source")
                .ok_or_else(AdapterError::invalid_request)?;
            checked(source, &["type", "media_type", "data", "url"])?;
            let source = match required_text(source, "type")? {
                "base64" => {
                    if required_text(source, "media_type")? != "application/pdf" {
                        return Err(AdapterError::parameter_unsupported_for(
                            "document.source.media_type",
                        ));
                    }
                    if source.get("url").is_some_and(|value| !value.is_null()) {
                        return Err(AdapterError::invalid_request());
                    }
                    PdfSource::Inline(required_text(source, "data")?)
                }
                "url" => {
                    checked(source, &["type", "url"])?;
                    PdfSource::Url(required_text(source, "url")?)
                }
                _ => return Err(AdapterError::parameter_unsupported_for("document.source")),
            };
            document(
                source,
                optional_text(part, "title")?.map(str::to_owned),
                None,
            )
        }
        _ => Err(AdapterError::parameter_unsupported()),
    }
}

fn inline_data_url(url: &str) -> AdapterResult<PdfSource<'_>> {
    url.strip_prefix(PDF_DATA_PREFIX)
        .map(PdfSource::Inline)
        .ok_or_else(|| AdapterError::parameter_unsupported_for("document.source"))
}

pub(in crate::protocol::adapter::translation::decode) fn document(
    source: PdfSource<'_>,
    filename: Option<String>,
    detail: Option<String>,
) -> AdapterResult<Block> {
    let url = match source {
        PdfSource::Inline(data) => {
            validate_base64(data, "document.source")?;
            format!("{PDF_DATA_PREFIX}{data}")
        }
        PdfSource::Url(url) => {
            validate_media_url(url, true, "document.source")?;
            url.to_owned()
        }
    };
    Ok(Block::Document {
        url,
        filename,
        detail,
    })
}
