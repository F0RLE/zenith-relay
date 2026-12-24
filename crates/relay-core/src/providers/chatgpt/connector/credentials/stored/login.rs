use super::super::error::{CredentialError, CredentialErrorCode};
use super::StoredCodexCredentials;
use crate::accounts::{
    AccountLoginNotes, ParsedImportItem, normalize_login_email, normalize_login_email_link,
    normalize_login_password, normalize_login_phone, normalize_login_totp_secret,
};

impl StoredCodexCredentials {
    pub fn login_notes(&self) -> AccountLoginNotes<&str> {
        self.profile.login_notes.as_deref()
    }

    pub fn apply_stored_login_material(
        mut self,
        phone: Option<String>,
        password: Option<String>,
        totp_secret: Option<String>,
    ) -> Self {
        let notes = &mut self.profile.login_notes;
        notes.phone = phone.as_deref().and_then(normalize_login_phone);
        notes.password = password.as_deref().and_then(normalize_login_password);
        notes.totp_secret = totp_secret.as_deref().and_then(normalize_login_totp_secret);
        self
    }

    pub fn fill_missing_login_from(mut self, previous_login: &Self) -> Self {
        let notes = &mut self.profile.login_notes;
        let previous = &previous_login.profile.login_notes;
        if notes.email_link.is_none() {
            notes.email_link.clone_from(&previous.email_link);
        }
        if notes.phone.is_none() {
            notes.phone.clone_from(&previous.phone);
        }
        if notes.password.is_none() {
            notes.password.clone_from(&previous.password);
        }
        if notes.totp_secret.is_none() {
            notes.totp_secret.clone_from(&previous.totp_secret);
        }
        self
    }

    pub fn inherit_login_notes_from(mut self, previous: &Self) -> Self {
        self.profile
            .login_notes
            .clone_from(&previous.profile.login_notes);
        self
    }

    pub fn replace_login_notes(
        mut self,
        notes: AccountLoginNotes<&str>,
    ) -> Result<Self, CredentialError> {
        self.profile.login_notes = validate_notes(notes)?;
        Ok(self)
    }

    /// Restore notes for an import whose grant the caller has already matched.
    pub fn restore_imported_login_notes(
        mut self,
        item: &ParsedImportItem,
    ) -> Result<Option<Self>, CredentialError> {
        let Some(notes) = item.restorable_login_notes(self.login_notes()) else {
            return Ok(None);
        };
        self.profile.login_notes = validate_notes(notes)?;
        Ok(Some(self))
    }
}

fn validate_notes(
    notes: AccountLoginNotes<&str>,
) -> Result<AccountLoginNotes<String>, CredentialError> {
    Ok(AccountLoginNotes {
        email: required_note(notes.email, normalize_login_email)?,
        email_link: required_note(notes.email_link, normalize_login_email_link)?,
        phone: required_note(notes.phone, normalize_login_phone)?,
        password: required_note(notes.password, normalize_login_password)?,
        totp_secret: required_note(notes.totp_secret, normalize_login_totp_secret)?,
    })
}

fn required_note(
    note_text: Option<&str>,
    normalize: fn(&str) -> Option<String>,
) -> Result<Option<String>, CredentialError> {
    let Some(trimmed) = note_text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    normalize(trimmed).map(Some).ok_or_else(|| {
        CredentialError::new(
            CredentialErrorCode::InvalidSecret,
            "account login note is invalid",
        )
    })
}
