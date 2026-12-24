use super::{
    CommandResult, StoredCodexCredentials, credential_local_error, lock_login_credentials,
};
use crate::local_pool::{
    accounts::credentials::credential_secret_ref,
    error::{LocalPoolError, Result},
    state::DesktopState,
    store::secret_store,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftFields {
    email: String,
    #[serde(default)]
    email_link: String,
    password: String,
    totp_secret: String,
}

impl Drop for DraftFields {
    fn drop(&mut self) {
        self.email.zeroize();
        self.email_link.zeroize();
        self.password.zeroize();
        self.totp_secret.zeroize();
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoginDraft {
    revision: String,
    fields: DraftFields,
}

fn invalid_draft() -> LocalPoolError {
    LocalPoolError::invalid_state("invalid sign-in notes draft")
}

impl DraftFields {
    fn into_draft(self) -> Result<Option<LoginDraft>> {
        // Preserve incomplete addresses and secrets while the user is typing.
        let fields = [
            &self.email,
            &self.email_link,
            &self.password,
            &self.totp_secret,
        ];
        if fields.iter().any(|field| field.len() > 16 * 1024) {
            return Err(invalid_draft());
        }
        if fields.iter().all(|field| field.trim().is_empty()) {
            return Ok(None);
        }
        Ok(Some(LoginDraft {
            revision: uuid::Uuid::new_v4().to_string(),
            fields: self,
        }))
    }

    fn merge(&self, saved: &StoredCodexCredentials) -> Result<StoredCodexCredentials> {
        let mut notes = saved.login_notes();
        if !self.email.trim().is_empty() {
            notes.email = Some(&self.email);
        }
        if !self.email_link.trim().is_empty() {
            notes.email_link = Some(&self.email_link);
        }
        if !self.password.trim().is_empty() {
            notes.password = Some(&self.password);
        }
        if !self.totp_secret.trim().is_empty() {
            notes.totp_secret = Some(&self.totp_secret);
        }
        saved
            .clone()
            .replace_login_notes(notes)
            .map_err(|_| invalid_draft())
    }
}

fn decode(encoded: &str) -> Result<LoginDraft> {
    serde_json::from_str(encoded).map_err(|_| invalid_draft())
}

#[tauri::command]
pub async fn reveal_local_login_draft() -> CommandResult<Option<LoginDraft>> {
    Ok(secret_store::load_login_draft()?
        .map(|value| decode(&Zeroizing::new(value)))
        .transpose()?)
}

#[tauri::command]
pub async fn save_local_login_draft(input: DraftFields) -> CommandResult<Option<String>> {
    let Some(draft) = input.into_draft()? else {
        secret_store::save_login_draft(None)?;
        return Ok(None);
    };
    let encoded = Zeroizing::new(serde_json::to_string(&draft).map_err(|_| invalid_draft())?);
    secret_store::save_login_draft(Some(&encoded))?;
    Ok(Some(draft.revision))
}

/// Only called after an ordinary sign-in commits, still under the setup guard.
pub(in crate::local_pool) async fn attach(
    account_id: &str,
    revision: &str,
    state: &DesktopState,
) -> Result<()> {
    let encoded = Zeroizing::new(secret_store::load_login_draft()?.ok_or_else(invalid_draft)?);
    let draft = decode(&encoded)?;
    if draft.revision != revision {
        return Err(invalid_draft());
    }
    let (_lock, credentials) = lock_login_credentials(account_id, state).await?;
    let updated = draft.fields.merge(&credentials)?;
    let account_ref =
        credential_secret_ref(updated.local_account_id()).map_err(credential_local_error)?;
    let value = updated.to_secret_json().map_err(credential_local_error)?;
    secret_store::attach_login_draft(&encoded, &account_ref, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> DraftFields {
        DraftFields {
            email: String::new(),
            email_link: String::new(),
            password: "synthetic-draft".into(),
            totp_secret: String::new(),
        }
    }

    #[test]
    fn only_editable_fields_round_trip_and_clearing_all_discards_the_draft() {
        let mut input = fields();
        input.email = "unfinished@".into();
        input.email_link = "https://mail.example.test/key?orderNo=fixture".into();
        input.totp_secret = "partial!".into();
        let draft = input.into_draft().unwrap().unwrap();
        let encoded = serde_json::to_string(&draft).unwrap();
        let restored = decode(&encoded).unwrap();
        assert_eq!(restored.revision, draft.revision);
        assert_eq!(restored.fields.email, "unfinished@");
        assert_eq!(restored.fields.email_link, draft.fields.email_link);
        assert_eq!(restored.fields.totp_secret, "partial!");
        assert_ne!(
            fields().into_draft().unwrap().unwrap().revision,
            draft.revision
        );
        let mut value = serde_json::to_value(&draft.fields).unwrap();
        value.as_object_mut().unwrap().remove("emailLink");
        let legacy: DraftFields = serde_json::from_value(value.clone()).unwrap();
        assert!(legacy.email_link.is_empty());
        value["emailCode"] = "not-stored".into();
        assert!(serde_json::from_value::<DraftFields>(value).is_err());
        let mut empty = fields();
        empty.password.clear();
        empty.email_link = "https://mail.example.test/only".into();
        let mut empty = empty.into_draft().unwrap().unwrap().fields;
        empty.email_link.clear();
        assert!(empty.into_draft().unwrap().is_none());
    }

    #[test]
    fn attachment_validates_notes_and_keeps_signed_in_email_phone_and_untouched_fields() {
        let saved = StoredCodexCredentials::new(
            "account_fixture",
            "synthetic-access".into(),
            None,
            None,
            None,
            1,
            1,
            Some("person@example.test".into()),
            None,
            None,
            None,
            None,
            false,
        )
        .unwrap()
        .apply_stored_login_material(
            Some("+15550000123".into()),
            Some("old-password".into()),
            Some("GEZDGNBVGY3TQOJQ".into()),
        );
        let mut input = fields();
        input.email_link = "https://mail.example.test/key?orderNo=fixture".into();
        let updated = input.merge(&saved).unwrap();
        assert_eq!(
            updated.login_notes().email_link,
            Some(input.email_link.as_str())
        );
        assert_eq!(updated.email(), Some("person@example.test"));
        assert_eq!(updated.phone(), Some("+15550000123"));
        assert_eq!(updated.password(), Some("synthetic-draft"));
        assert_eq!(updated.totp_secret(), Some("GEZDGNBVGY3TQOJQ"));
        input.totp_secret = "partial!".into();
        assert!(input.merge(&saved).is_err());
    }
}
