use std::fmt;

#[derive(Debug)]
pub enum Error {
    Validation(String),
    UnsupportedWireApi,
    UpstreamBodyTooLarge,
    Upstream(reqwest::Error),
    ManagementHttpUnavailable,
    UpstreamStatus(u16),
    MultipleCatalogFailures,
    CatalogRefusal { status: u16, category: &'static str },
    InvalidUpstreamResponse(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(message) => formatter.write_str(message),
            Self::UnsupportedWireApi => {
                formatter.write_str("only the Responses wire API is supported")
            }
            Self::UpstreamBodyTooLarge => {
                formatter.write_str("upstream response body is too large")
            }
            Self::Upstream(_) => formatter.write_str("upstream request failed"),
            Self::ManagementHttpUnavailable => {
                formatter.write_str("management HTTP request could not be admitted or sent")
            }
            Self::UpstreamStatus(status) | Self::CatalogRefusal { status, .. } => {
                write!(formatter, "upstream model discovery failed (HTTP {status})")
            }
            Self::MultipleCatalogFailures => {
                formatter.write_str("source catalog reads failed for different reasons")
            }
            Self::InvalidUpstreamResponse(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Upstream(error) => Some(error),
            Self::UpstreamStatus(_) => None,
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        Self::Upstream(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn safe_error_code(error_code: &str) -> String {
    let trimmed_code = error_code.trim();
    if valid_error_code(trimmed_code) {
        trimmed_code.to_string()
    } else {
        "redacted".to_string()
    }
}

pub fn normalize_error_code(error_code: &str) -> Option<String> {
    let trimmed_code = error_code.trim();
    valid_error_code(trimmed_code).then(|| trimmed_code.to_ascii_lowercase())
}

fn valid_error_code(error_code: &str) -> bool {
    !error_code.is_empty()
        && error_code.len() <= 64
        && error_code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::{Error, normalize_error_code, safe_error_code};

    #[test]
    fn upstream_discovery_status_is_actionable_without_exposing_response_body() {
        assert_eq!(
            Error::UpstreamStatus(401).to_string(),
            "upstream model discovery failed (HTTP 401)"
        );
    }

    #[test]
    fn error_codes_are_bounded_and_redacted() {
        assert_eq!(safe_error_code(" code-1 "), "code-1");
        assert_eq!(normalize_error_code(" CODE-1 ").as_deref(), Some("code-1"));
        assert_eq!(safe_error_code("contains whitespace"), "redacted");
        assert_eq!(normalize_error_code("<script>"), None);
    }
}
