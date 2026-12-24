use std::fmt;

/// Optional notes whose values are never included in debug output.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct AccountLoginNotes<T> {
    pub email: Option<T>,
    pub email_link: Option<T>,
    pub phone: Option<T>,
    pub password: Option<T>,
    pub totp_secret: Option<T>,
}

impl<T> AccountLoginNotes<T> {
    pub fn debug_fields(&self, debug: &mut fmt::DebugStruct<'_, '_>) {
        debug
            .field("email", &self.email.as_ref().map(|_| "[redacted]"))
            .field(
                "email_link",
                &self.email_link.as_ref().map(|_| "[redacted]"),
            )
            .field("phone", &self.phone.as_ref().map(|_| "[redacted]"))
            .field("password", &self.password.as_ref().map(|_| "[redacted]"))
            .field(
                "totp_secret",
                &self.totp_secret.as_ref().map(|_| "[redacted]"),
            );
    }
}

impl AccountLoginNotes<String> {
    pub(crate) fn as_deref(&self) -> AccountLoginNotes<&str> {
        AccountLoginNotes {
            email: self.email.as_deref(),
            email_link: self.email_link.as_deref(),
            phone: self.phone.as_deref(),
            password: self.password.as_deref(),
            totp_secret: self.totp_secret.as_deref(),
        }
    }
}

impl<T> fmt::Debug for AccountLoginNotes<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("AccountLoginNotes");
        self.debug_fields(&mut debug);
        debug.finish()
    }
}

/// Optional sign-in notes stored with an account credential.
/// Empty or malformed values are dropped. Callers must not log the input.
pub fn normalize_login_email(email_text: &str) -> Option<String> {
    validated_login_email(email_text).map(str::to_owned)
}

/// A private bookmark, not permission to fetch it. Preserve signed URLs verbatim.
pub fn normalize_login_email_link(text: &str) -> Option<String> {
    let link = text.trim();
    let authority = link
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    if link.len() > 2048
        || authority.is_empty()
        || authority.contains('@')
        || link.contains('\\')
        || link.chars().any(|c| c.is_control() || c.is_whitespace())
        || !url::Url::parse(link).ok()?.has_host()
    {
        return None;
    }
    Some(link.to_owned())
}

pub fn mask_account_email(email: &str) -> String {
    let Some((local, domain)) =
        validated_login_email(email).and_then(|email| email.split_once('@'))
    else {
        return "****".into();
    };
    let local = local.chars().next().unwrap_or('*');
    let (domain, suffix) = domain.rsplit_once('.').unwrap_or((domain, ""));
    let domain = domain.chars().next().unwrap_or('*');
    if suffix.is_empty() {
        format!("{local}***@{domain}***")
    } else {
        format!("{local}***@{domain}***.{suffix}")
    }
}

pub(super) fn validated_login_email(email_text: &str) -> Option<&str> {
    let trimmed_email = email_text.trim();
    if trimmed_email.len() < 3
        || trimmed_email.len() > 320
        || trimmed_email
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return None;
    }
    let (local, domain) = trimmed_email.split_once('@')?;
    if local.is_empty() || domain.is_empty() || domain.contains('@') || local.contains('@') {
        return None;
    }
    Some(trimmed_email)
}

pub fn normalize_login_phone(phone_text: &str) -> Option<String> {
    let trimmed_phone = phone_text.trim();
    if trimmed_phone.is_empty()
        || trimmed_phone.len() > 32
        || !trimmed_phone
            .chars()
            .any(|character| character.is_ascii_digit())
        || !trimmed_phone.chars().all(|character| {
            character.is_ascii_digit() || matches!(character, '+' | '-' | ' ' | '(' | ')')
        })
    {
        return None;
    }
    Some(trimmed_phone.to_string())
}

pub fn normalize_login_password(password_text: &str) -> Option<String> {
    let trimmed_password = password_text.trim();
    if trimmed_password.is_empty()
        || trimmed_password.len() > 1_024
        || trimmed_password.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed_password.to_string())
}

pub fn normalize_login_totp_secret(totp_text: &str) -> Option<String> {
    let compact: String = totp_text
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '-')
        .collect();
    let compact = compact.trim_end_matches('=').to_ascii_uppercase();
    if !(8..=128).contains(&compact.len())
        || !compact
            .chars()
            .all(|character| matches!(character, 'A'..='Z' | '2'..='7'))
    {
        return None;
    }
    Some(compact)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_notes_keep_present_values_and_drop_malformed_ones() {
        assert_eq!(
            normalize_login_email(" person@example.test "),
            Some("person@example.test".to_string())
        );
        assert_eq!(normalize_login_email("not-an-email"), None);
        let bookmark = "https://mail.example.test/key?orderNo=fixture+%2B&type=html";
        assert_eq!(
            normalize_login_email_link(&format!(" {bookmark} ")).as_deref(),
            Some(bookmark)
        );
        for bad in [
            "http://mail.example.test",
            "https:///box",
            "https://x@y.test",
            "https://x.test/\ncode",
        ] {
            assert_eq!(normalize_login_email_link(bad), None);
        }
        assert_eq!(
            normalize_login_email_link(&format!("{bookmark}{}", "x".repeat(2048))),
            None
        );
        assert_eq!(
            normalize_login_phone(" 950-000-000 "),
            Some("950-000-000".to_string())
        );
        assert_eq!(normalize_login_phone("phone"), None);
        assert_eq!(
            normalize_login_password(" synthetic-password "),
            Some("synthetic-password".to_string())
        );
        assert_eq!(normalize_login_password("bad\npassword"), None);
        assert_eq!(
            normalize_login_totp_secret("gezd gnbv-gy3t qojq"),
            Some("GEZDGNBVGY3TQOJQ".to_string())
        );
        assert_eq!(normalize_login_totp_secret("11111111"), None);
    }
}
