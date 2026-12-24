use reqwest::Client;
use serde::Serialize;
use std::time::Duration;
use url::Url;

use super::normalize_login_email;

/// Default provider template. Any HTTP(S) link can be passed to `fetch_email_code`.
pub const DEFAULT_EMAIL_CODE_LINK_TEMPLATE: &str =
    "https://api.icmail.pro/api/free/v4/getcode?id={email}";
const EMAIL_CODE_MAX_BYTES: usize = 64 * 1024;
const EMAIL_CODE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountEmailCode {
    pub code: String,
    pub link: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmailCodeError {
    InvalidEmail,
    InvalidLink,
    Request,
    Status(u16),
    Body,
    InvalidResponse,
}

impl std::fmt::Display for EmailCodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidEmail => formatter.write_str("account email is invalid"),
            Self::InvalidLink => formatter.write_str("email code link is invalid"),
            Self::Request => formatter.write_str("email code request failed"),
            Self::Status(status) => write!(formatter, "email code request returned {status}"),
            Self::Body => formatter.write_str("email code response is invalid"),
            Self::InvalidResponse => formatter.write_str("email code response has no code"),
        }
    }
}

impl std::error::Error for EmailCodeError {}

/// Build a code lookup link from a template containing `{email}`.
pub fn email_code_link_with_template(template: &str, email: &str) -> Option<String> {
    let email = normalize_login_email(email)?;
    let encoded: String = url::form_urlencoded::byte_serialize(email.as_bytes()).collect();
    let link = template.trim().replace("{email}", &encoded);
    let url = Url::parse(&link).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.to_string())
}

/// Build the default code lookup link from the saved login email.
pub fn email_code_link(email: &str) -> Option<String> {
    email_code_link_with_template(DEFAULT_EMAIL_CODE_LINK_TEMPLATE, email)
}

/// The endpoint returns metadata around the login code; only the code is useful.
pub fn parse_email_code(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return None;
    }
    let code = match value.get("code")? {
        serde_json::Value::String(code) => code.trim().to_owned(),
        serde_json::Value::Number(code) => code.to_string(),
        _ => return None,
    };
    if code.is_empty()
        || code.len() > 32
        || code
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return None;
    }
    Some(code)
}

pub async fn fetch_email_code(client: &Client, link: &str) -> Result<String, EmailCodeError> {
    let url = Url::parse(link).map_err(|_| EmailCodeError::InvalidLink)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(EmailCodeError::InvalidLink);
    }
    let mut response = client
        .get(url)
        .timeout(EMAIL_CODE_TIMEOUT)
        .send()
        .await
        .map_err(|_| EmailCodeError::Request)?;
    if !response.status().is_success() {
        return Err(EmailCodeError::Status(response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > EMAIL_CODE_MAX_BYTES as u64)
    {
        return Err(EmailCodeError::Body);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| EmailCodeError::Body)? {
        if body.len().saturating_add(chunk.len()) > EMAIL_CODE_MAX_BYTES {
            return Err(EmailCodeError::Body);
        }
        body.extend_from_slice(&chunk);
    }
    let text = std::str::from_utf8(&body).map_err(|_| EmailCodeError::Body)?;
    parse_email_code(text).ok_or(EmailCodeError::InvalidResponse)
}

pub async fn fetch_email_code_for_email(
    client: &Client,
    email: &str,
) -> Result<AccountEmailCode, EmailCodeError> {
    let link = email_code_link(email).ok_or(EmailCodeError::InvalidEmail)?;
    let code = fetch_email_code(client, &link).await?;
    Ok(AccountEmailCode { code, link })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_code_link_encodes_the_saved_email() {
        let link = email_code_link(" wiriest-anguish-8m+a5tgp6@icloud.com ").unwrap();
        let url = Url::parse(&link).unwrap();
        assert_eq!(url.host_str(), Some("api.icmail.pro"));
        assert_eq!(url.path(), "/api/free/v4/getcode");
        let id = url
            .query_pairs()
            .find(|(key, _)| key == "id")
            .map(|(_, value)| value.into_owned());
        assert_eq!(id.as_deref(), Some("wiriest-anguish-8m+a5tgp6@icloud.com"));
        assert_eq!(email_code_link("not-an-email"), None);
        assert_eq!(
            email_code_link_with_template(
                "https://mail.example.test/code?to={email}",
                "person@example.test"
            ),
            Some("https://mail.example.test/code?to=person%40example.test".to_string())
        );
    }

    #[test]
    fn parses_only_the_code_from_email_response() {
        let body = r#"{"code":"819465","cursor":1796648219230,"kind":"chatgpt","link":"","ok":true,"recipient":"person@example.test","subject":"temporary code"}"#;
        assert_eq!(parse_email_code(body), Some("819465".to_string()));
        assert_eq!(parse_email_code(r#"{"code":"","ok":true}"#), None);
        assert_eq!(parse_email_code(r#"{"code":"123456","ok":false}"#), None);
        assert_eq!(parse_email_code(r#"{"code":"12 34","ok":true}"#), None);
        assert_eq!(parse_email_code("not json"), None);
    }
}
