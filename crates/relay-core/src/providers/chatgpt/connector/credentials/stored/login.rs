use super::super::error::{CredentialError, CredentialErrorCode};
use super::StoredCodexCredentials;
use crate::accounts::{
    normalize_login_email, normalize_login_password, normalize_login_phone,
    normalize_login_totp_secret,
};

impl StoredCodexCredentials {
    pub fn apply_stored_login_material(
        mut self,
        phone: Option<String>,
        password: Option<String>,
        totp_secret: Option<String>,
    ) -> Self {
        self.profile.phone = phone.and_then(|phone_value| normalize_login_phone(&phone_value));
        self.profile.password =
            password.and_then(|password_value| normalize_login_password(&password_value));
        self.profile.totp_secret = totp_secret
            .and_then(|totp_secret_value| normalize_login_totp_secret(&totp_secret_value));
        self
    }

    pub fn fill_missing_login_from(mut self, previous_login: &Self) -> Self {
        let profile = &mut self.profile;
        let previous = &previous_login.profile;
        if profile.phone.is_none() {
            profile.phone.clone_from(&previous.phone);
        }
        if profile.password.is_none() {
            profile.password.clone_from(&previous.password);
        }
        if profile.totp_secret.is_none() {
            profile.totp_secret.clone_from(&previous.totp_secret);
        }
        self
    }

    pub fn inherit_login_notes_from(mut self, previous: &Self) -> Self {
        let before = &previous.profile;
        self.profile.email.clone_from(&before.email);
        self.profile.phone.clone_from(&before.phone);
        self.profile.password.clone_from(&before.password);
        self.profile.totp_secret.clone_from(&before.totp_secret);
        self
    }

    pub fn replace_login_notes(
        mut self,
        email: String,
        phone: String,
        password: String,
        totp_secret: String,
    ) -> Result<Self, CredentialError> {
        self.profile.email = required_note(&email, normalize_login_email)?;
        self.profile.phone = required_note(&phone, normalize_login_phone)?;
        self.profile.password = required_note(&password, normalize_login_password)?;
        self.profile.totp_secret = required_note(&totp_secret, normalize_login_totp_secret)?;
        Ok(self)
    }
}

fn required_note(
    note_text: &str,
    normalize: fn(&str) -> Option<String>,
) -> Result<Option<String>, CredentialError> {
    let trimmed = note_text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    normalize(trimmed).map(Some).ok_or_else(|| {
        CredentialError::new(
            CredentialErrorCode::InvalidSecret,
            "account login note is invalid",
        )
    })
}
