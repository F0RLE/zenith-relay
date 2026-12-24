use super::{Error, Purpose, Result, Vault};
use axum::body::Bytes;
use ring::{digest, hmac};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Bind the bytes parsed by the vault to the owner's upload approval.
pub(crate) struct WebUpload {
    verifier: Zeroizing<[u8; 32]>,
    body: Bytes,
}

impl WebUpload {
    pub(crate) fn new(verifier: Zeroizing<[u8; 32]>, body: Bytes) -> Self {
        Self { verifier, body }
    }

    pub(super) fn verifier_digest(&self) -> digest::Digest {
        digest::digest(&digest::SHA256, self.verifier.as_ref())
    }

    pub(crate) const OPENROUTER: &'static [u8] = b"Zenith Relay OpenRouter PKCE v1\n";
    pub(crate) const HUGGINGFACE: &'static [u8] = b"Zenith Relay Hugging Face Device v1\n";
    pub(crate) const VERTEX: &'static [u8] = b"Zenith Relay Vertex Service v1\n";
    pub(crate) const SUBSCRIPTION: &'static [u8] = b"Zenith Relay Subscription Key v1\n";
    pub(crate) const GRANT_STATUS: &'static [u8] = b"Zenith Relay Grant Status v1\n";
    const PARTNER: &'static [u8] = b"Zenith Relay Partner ";
    pub(crate) const COPILOT_REBIND: &'static [u8] =
        b"Zenith Relay Partner github.copilot_device rebind v1\n";

    pub(super) fn copilot_rebind(&self) -> bool {
        self.body.as_ref() == Self::COPILOT_REBIND
    }

    pub(crate) fn requires_external_login(&self) -> bool {
        [Self::OPENROUTER, Self::HUGGINGFACE, Self::PARTNER]
            .iter()
            .any(|prefix| self.body.starts_with(prefix))
    }

    pub(crate) fn grant_status(&self) -> bool {
        self.body.as_ref() == Self::GRANT_STATUS
    }

    pub(crate) fn partner_reply(&mut self) -> Option<Bytes> {
        let tail = self.body.strip_prefix(Self::PARTNER)?;
        let end = tail.iter().position(|&b| b == b'\n')?;
        Some(self.body.split_off(Self::PARTNER.len() + end + 1))
    }

    pub(super) fn partner_matches(
        &self,
        provider: zenith_relay_core::providers::partner::Provider,
    ) -> bool {
        use zenith_relay_core::providers::connectors::AccountConnector;
        if self.copilot_rebind() {
            return provider == zenith_relay_core::providers::partner::Provider::Copilot;
        }
        self.body
            .strip_prefix(Self::PARTNER)
            .and_then(|tail| tail.strip_suffix(b" v1\n"))
            == Some(provider.connector_id().as_bytes())
    }

    pub(crate) fn valid_source_size(&self) -> bool {
        match self.vertex_document() {
            Some(bytes) => bytes.len() <= zenith_relay_core::providers::vertex::MAX_DOCUMENT_BYTES,
            None => self.body.len() <= zenith_relay_hosted_device::MAX_SOURCE_UPLOAD_BYTES,
        }
    }

    pub(crate) fn device_reply(&mut self) -> Option<Bytes> {
        self.body
            .starts_with(Self::HUGGINGFACE)
            .then(|| self.body.split_off(Self::HUGGINGFACE.len()))
    }

    pub(crate) fn vertex_document(&self) -> Option<&[u8]> {
        self.body.strip_prefix(Self::VERTEX)
    }

    /// Unlike an interactive challenge, the approved MAC covers the entire
    /// frame, including the selected plan and every byte of the secret.
    pub(crate) fn subscription(&self) -> Option<&[u8]> {
        self.body.strip_prefix(Self::SUBSCRIPTION)
    }

    /// The only approved credential payload is a domain-separated instruction
    /// (not a valid static key). The optional challenge reply is checked by
    /// the provider against this worker's single-use, operation-bound verifier.
    pub(crate) fn openrouter_reply(&mut self) -> Option<Bytes> {
        self.body
            .starts_with(Self::OPENROUTER)
            .then(|| self.body.split_off(Self::OPENROUTER.len()))
    }

    pub(super) fn verified_body(&self, mac: &[u8]) -> Result<&[u8]> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.verifier.as_ref());
        hmac::verify(&key, &self.body, mac).map_err(|_| Error::Conflict)?;
        Ok(&self.body)
    }
}

impl Vault {
    pub(super) async fn legacy_allowed(
        tx: &mut Transaction<'_, Postgres>,
        origin: &str,
    ) -> Result<bool> {
        sqlx::query_scalar("SELECT relay_hosted.desktop_legacy_allowed($1)")
            .bind(origin)
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| Error::Database)
    }

    pub(crate) async fn allow_external_login(&self, origin: &str, op: Uuid) -> Result<()> {
        // Preflight only. Recheck the live binding in each challenge/commit
        // transaction rather than holding locks over an issuer round trip.
        self.begin_web_upload(origin, op, false)
            .await?
            .rollback()
            .await
            .map_err(|_| Error::Database)
    }

    pub(super) async fn begin_web_upload(
        &self,
        origin: &str,
        op: Uuid,
        proxy: bool,
    ) -> Result<Transaction<'_, Postgres>> {
        crate::db::closed_setup(&self.pool, origin)
            .await
            .map_err(|_| Error::Database)?;
        let mut tx = self.pool.begin().await.map_err(|_| Error::Database)?;
        // Hold the policy and grant locks through the actual vault write.
        let allowed: bool =
            sqlx::query_scalar("SELECT relay_hosted.desktop_upload_allowed($1,$2,$3)")
                .bind(origin)
                .bind(op)
                .bind(proxy)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| Error::Database)?;
        if !allowed {
            return Err(Error::Stale);
        }
        Ok(tx)
    }

    /// Use the same locked revision for static keys, plans and issued grants.
    /// The caller must still verify that the credential kind can be replaced.
    pub(super) async fn prepare_web_edit(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        origin: &str,
        op: Uuid,
        verifier: &digest::Digest,
        replace_key: bool,
    ) -> Result<(Uuid, i64)> {
        sqlx::query_as("SELECT * FROM relay_hosted.prepare_web_source_edit($1,$2,$3,$4,$5)")
            .bind(origin)
            .bind(self.installation)
            .bind(op)
            .bind(verifier.as_ref())
            .bind(replace_key)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| Error::Database)?
            .ok_or(Error::Stale)
    }

    pub(super) async fn provider_for_edit(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        target: Uuid,
        revision: i64,
    ) -> Result<Zeroizing<Vec<u8>>> {
        self.slot(tx, target, Purpose::Provider)
            .await?
            .filter(|slot| slot.revision == revision)
            .ok_or(Error::Stale)?
            .unseal(&self.files, target, Purpose::Provider)
    }

    pub(super) async fn finish_web_source(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        origin: &str,
        op: Uuid,
        verifier: &digest::Digest,
    ) -> Result<bool> {
        sqlx::query_scalar("SELECT relay_hosted.finish_web_source($1,$2,$3,$4)")
            .bind(origin)
            .bind(self.installation)
            .bind(op)
            .bind(verifier.as_ref())
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| Error::Database)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partner_approval_covers_the_exact_method_not_the_pending_reply() {
        use zenith_relay_core::providers::partner::Provider;
        let verifier = [7; 32];
        let key = hmac::Key::new(hmac::HMAC_SHA256, &verifier);
        let marker = b"Zenith Relay Partner anthropic.claude_pkce v1\n";
        let mac = hmac::sign(&key, marker);
        for reply in [
            "",
            "attempt",
            "attempt\ncancel",
            "attempt\nhttp://127.0.0.1:4567/callback",
        ] {
            let frame = [marker.as_slice(), reply.as_bytes()].concat();
            let mut upload = WebUpload::new(Zeroizing::new(verifier), frame.into());
            assert_eq!(upload.partner_reply().unwrap().as_ref(), reply.as_bytes());
            assert!(upload.partner_matches(Provider::Claude));
            assert!(!upload.partner_matches(Provider::GoogleUltra));
            assert_eq!(upload.verified_body(mac.as_ref()), Ok(marker.as_slice()));
        }
        let mut changed = WebUpload::new(
            Zeroizing::new(verifier),
            Bytes::from_static(b"Zenith Relay Partner anthropic.claude_pkce v2\nattempt"),
        );
        assert!(changed.partner_reply().is_some());
        assert!(!changed.partner_matches(Provider::Claude));
        assert!(changed.verified_body(mac.as_ref()).is_err());
    }

    #[test]
    fn only_a_service_account_document_can_exceed_the_source_key_frame_limit() {
        let valid = |prefix: &[u8], length| {
            let mut frame = prefix.to_vec();
            frame.resize(prefix.len() + length, b'a');
            WebUpload::new(Zeroizing::new([7; 32]), frame.into()).valid_source_size()
        };
        let limit = zenith_relay_hosted_device::MAX_SOURCE_UPLOAD_BYTES;
        assert!(valid(b"", limit));
        assert!(!valid(b"", limit + 1));
        assert!(!valid(WebUpload::HUGGINGFACE, limit));
        assert!(!valid(WebUpload::OPENROUTER, limit));
        let document = zenith_relay_core::providers::vertex::MAX_DOCUMENT_BYTES;
        assert!(valid(WebUpload::VERTEX, document));
        assert!(!valid(WebUpload::VERTEX, document + 1));
    }

    #[test]
    fn upload_requires_the_approved_verifier_and_exact_bytes() {
        let body = Bytes::from_static(b"synthetic upload\n");
        let verifier = [7; 32];
        let key = hmac::Key::new(hmac::HMAC_SHA256, &verifier);
        let mac = hmac::sign(&key, &body);
        let upload = WebUpload::new(Zeroizing::new(verifier), body.clone());
        assert_eq!(
            upload.verifier_digest().as_ref(),
            digest::digest(&digest::SHA256, &verifier).as_ref()
        );
        assert_eq!(upload.verified_body(mac.as_ref()), Ok(body.as_ref()));

        let changed = body.slice(..body.len() - 1);
        for upload in [
            WebUpload::new(Zeroizing::new(verifier), changed),
            WebUpload::new(Zeroizing::new([8; 32]), body),
        ] {
            assert_eq!(upload.verified_body(mac.as_ref()), Err(Error::Conflict));
        }
    }
}
