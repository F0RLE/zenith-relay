use super::super::*;
use super::ImportDocument;

pub(super) fn parse_json_lines(import_document: &str) -> Result<ImportDocument, ImportError> {
    let non_empty_lines = import_document
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(MAX_IMPORT_ITEMS + 1)
        .collect::<Vec<_>>();
    if non_empty_lines.is_empty() {
        return Err(ImportError::new(
            ImportErrorCode::EmptyInput,
            "import content is empty",
        ));
    }
    check_item_count(non_empty_lines.len())?;

    let has_multiple_lines = non_empty_lines.len() > 1;
    let mut parsed_lines = Vec::with_capacity(non_empty_lines.len());
    // A raw token or a malformed row becomes an object in a batch.
    let mut depth = 2;
    for line in non_empty_lines {
        match super::strict_json::parse(line) {
            Ok(json_value) => {
                depth = depth.max(json_depth(&json_value)?);
                parsed_lines.push(Some(json_value));
            }
            Err(error) => {
                let value = match error {
                    super::strict_json::ParseError::Invalid => {
                        raw_access_token(line).map(access_token_value)
                    }
                    super::strict_json::ParseError::DuplicateField => None,
                };
                if value.is_none() && !has_multiple_lines {
                    return Err(ImportError::new(
                        ImportErrorCode::MalformedJson,
                        "import content is not valid JSON or an access token",
                    ));
                }
                parsed_lines.push(value);
            }
        }
    }
    Ok(ImportDocument::JsonLines {
        lines: parsed_lines,
        depth,
    })
}

pub(in crate::accounts::import) fn token_object(value: &Value) -> Option<Value> {
    value
        .as_str()
        .and_then(raw_access_token)
        .map(access_token_value)
}

fn raw_access_token(token_text: &str) -> Option<&str> {
    let trimmed_token = token_text.trim();
    let token = trimmed_token
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("bearer "))
        .and_then(|_| trimmed_token.get(7..))
        .map(str::trim)
        .unwrap_or(trimmed_token);
    if token.is_empty()
        || token.len() > MAX_RAW_TOKEN_BYTES
        || !token.is_ascii()
        || token
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return None;
    }
    let mut parts = token.split('.');
    let jwt = matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(header), Some(payload), Some(signature), None)
            if !header.is_empty() && !payload.is_empty() && !signature.is_empty()
    );
    (jwt || token
        .strip_prefix("at-")
        .is_some_and(|suffix| !suffix.is_empty()))
    .then_some(token)
}

fn access_token_value(token: &str) -> Value {
    serde_json::json!({ "access_token": token })
}
