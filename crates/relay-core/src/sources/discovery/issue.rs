use super::SourceDiscovery;
use crate::{Error, WireApi, error_codes as codes};
use serde::{Deserialize, Serialize};

/// Catalog evidence, not a generation failure or a verdict on the whole source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCatalogIssue {
    #[serde(deserialize_with = "catalog_code")]
    pub code: String,
    pub status: Option<u16>,
    pub protocol: Option<WireApi>,
    pub partial: bool,
}

fn catalog_code<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let code = String::deserialize(input)?;
    Ok(codes::definition(&code)
        .map_or(codes::SOURCE_MODEL_DISCOVERY_FAILED, |def| def.code)
        .to_owned())
}

impl SourceCatalogIssue {
    pub fn from_error(error: &Error) -> Self {
        let code = match error {
            Error::CatalogRefusal { category, status } => {
                return Self::new(category, Some(*status));
            }
            Error::UpstreamStatus(status) => return Self::http(*status),
            Error::Upstream(error) if error.is_timeout() => codes::MODELS_TIMEOUT,
            Error::Upstream(_) => codes::MODELS_TRANSPORT,
            Error::Validation(_) => codes::SOURCE_INVALID,
            Error::UnsupportedWireApi => codes::SOURCE_POOL_PROTOCOL_UNSUPPORTED,
            Error::UpstreamBodyTooLarge => codes::MODELS_RESPONSE_TOO_LARGE,
            Error::InvalidUpstreamResponse(_) => codes::MODELS_INVALID_RESPONSE,
            Error::MultipleCatalogFailures | Error::ManagementHttpUnavailable => {
                codes::SOURCE_MODEL_DISCOVERY_FAILED
            }
        };
        Self::new(code, None)
    }

    fn http(status: u16) -> Self {
        let code = match status {
            401 => codes::MODELS_UNAUTHORIZED,
            403 => codes::MODELS_FORBIDDEN,
            404 => codes::MODELS_ENDPOINT_NOT_FOUND,
            408 | 504 => codes::MODELS_TIMEOUT,
            429 => codes::MODELS_RATE_LIMITED,
            529 => codes::UPSTREAM_OVERLOADED,
            500..=599 => codes::UPSTREAM_UNAVAILABLE,
            _ => codes::MODELS_HTTP_STATUS,
        };
        Self::new(code, Some(status))
    }

    fn new(code: &str, status: Option<u16>) -> Self {
        Self {
            code: code.to_owned(),
            status,
            protocol: None,
            partial: false,
        }
    }

    /// Only recognize Relay's former exact format. Never search user or
    /// provider text for a status, especially after a `Messages:` prefix.
    pub fn from_legacy_summary(summary: &str) -> Option<Self> {
        let http = |s: &str| {
            let digits = s
                .strip_prefix("upstream model discovery failed (HTTP ")?
                .strip_suffix(')')?;
            let status = digits.parse::<u16>().ok()?;
            (digits.len() == 3 && (400..600).contains(&status)).then(|| Self::http(status))
        };
        let Some(detail) = summary.strip_prefix("source model catalog refresh is incomplete: ")
        else {
            return http(summary);
        };
        let mut issue = Self::new(codes::SOURCE_MODEL_DISCOVERY_FAILED, None);
        if let Some((name, message)) = detail.split_once(": ")
            && let Some(status) = http(message)
        {
            issue = status;
            issue.protocol = match name {
                "Responses" => Some(WireApi::Responses),
                "ChatCompletions" => Some(WireApi::ChatCompletions),
                "Messages" => Some(WireApi::Messages),
                "GeminiGenerateContent" => Some(WireApi::Gemini),
                "GeminiInteractions" => Some(WireApi::GeminiInteractions),
                _ => return None,
            };
        }
        issue.partial = true;
        Some(issue)
    }
}

impl SourceDiscovery {
    pub fn catalog_issue(&self) -> Option<SourceCatalogIssue> {
        let first = self.failures.first()?;
        let mut issue = if self.failures.iter().all(|f| f.issue == first.issue) {
            first.issue.clone()
        } else {
            SourceCatalogIssue::new(codes::SOURCE_MODEL_DISCOVERY_FAILED, None)
        };
        let upstream = first.binding.upstream_protocol();
        if self
            .failures
            .iter()
            .all(|f| f.binding.upstream_protocol() == upstream)
        {
            issue.protocol = Some(upstream.wire_api());
        }
        issue.partial = true;
        Some(issue)
    }
}
