use super::{
    Error, ProvisionResult, Purpose, Result, Vault, WebUpload, lock_transaction,
    provision::{ProxyInput, normalize_proxy_secret},
};
use uuid::Uuid;
use zenith_relay_hosted_device::split_source_upload;

type KeyUploadPlan = (Uuid, bool, Vec<u8>, Option<String>, bool);

impl Vault {
    pub(crate) async fn openrouter_permit(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
        claim: bool,
    ) -> Result<u64> {
        let mut tx = self.begin_web_upload(origin, op, false).await?;
        let step = if claim { "claim" } else { "begin" };
        let ttl = self
            .check_openrouter(&mut tx, origin, op, upload, step)
            .await?;
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(ttl)
    }

    async fn check_openrouter(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
        step: &str,
    ) -> Result<u64> {
        let (mac, ttl): (Vec<u8>, i64) = sqlx::query_as(
            "SELECT * FROM relay_hosted.openrouter_web_authorization($1,$2,$3,$4,$5)",
        )
        .bind(origin)
        .bind(self.installation)
        .bind(op)
        .bind(upload.verifier_digest().as_ref())
        .bind(step)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)?
        .ok_or(Error::Stale)?;
        if ttl <= 0 || upload.verified_body(&mac)? != WebUpload::OPENROUTER {
            return Err(Error::Stale);
        }
        Ok(ttl as u64)
    }

    /// A one-use, session-bound permit is consumed only with the encrypted slots.
    pub(crate) async fn commit_web_source(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<Option<Uuid>> {
        self.commit_intake(origin, op, upload, None).await
    }

    pub(crate) async fn commit_openrouter(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
        issued: &str,
    ) -> Result<Option<Uuid>> {
        if !issued.starts_with("sk-or-") {
            return Err(Error::Invalid);
        }
        self.commit_intake(origin, op, upload, Some(issued)).await
    }

    async fn commit_intake(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
        issued: Option<&str>,
    ) -> Result<Option<Uuid>> {
        let digest = upload.verifier_digest();
        let mut tx = self.begin_web_upload(origin, op, false).await?;
        if issued.is_some() {
            self.check_openrouter(&mut tx, origin, op, upload, "store")
                .await?;
        }
        let grant: Option<KeyUploadPlan> =
            sqlx::query_as("SELECT * FROM relay_hosted.web_key_upload_plan($1,$2,$3,$4)")
                .bind(origin)
                .bind(self.installation)
                .bind(op)
                .bind(digest.as_ref())
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| Error::Database)?;
        let Some((source, proxied, mac, edit_route, service_account)) = grant else {
            return Ok(None);
        };
        let body = upload.verified_body(&mac)?;
        let (provider, raw_proxy) = match issued {
            Some(key) if !proxied && matches!(edit_route.as_deref(), None | Some("keep")) => {
                (key, None)
            }
            Some(_) => return Err(Error::Invalid),
            None => split_source_upload(body).ok_or(Error::Invalid)?,
        };
        let replace_key = !provider.is_empty();
        if proxied != raw_proxy.is_some()
            || (service_account && replace_key)
            || (!replace_key && edit_route.as_deref() != Some("keep"))
            || (replace_key && !crate::outbound::valid_metered_key(provider.as_bytes()))
        {
            return Err(Error::Invalid);
        }
        let saved = raw_proxy
            .and_then(|value| value.strip_prefix("saved:"))
            .map(|id| Uuid::parse_str(id).map_err(|_| Error::Invalid))
            .transpose()?;
        lock_transaction(&mut tx, true).await?;
        self.verify_marker()?;
        let saved_secret = match saved {
            Some(id) => Some(self.read_saved_proxy(&mut tx, id).await?),
            None => None,
        };
        let proxy = raw_proxy
            .filter(|_| saved.is_none())
            .map(normalize_proxy_secret)
            .transpose()?;
        let route = saved_secret
            .as_deref()
            .map(Vec::as_slice)
            .or_else(|| proxy.as_ref().map(|url| url.as_bytes()));
        if edit_route.is_some() {
            let (target, revision) = self
                .prepare_web_edit(&mut tx, origin, op, &digest, replace_key)
                .await?;
            if replace_key {
                let saved = self.provider_for_edit(&mut tx, target, revision).await?;
                if saved.starts_with(super::grants::MAGIC.as_bytes()) {
                    return Err(Error::Conflict);
                }
                self.put_slot(
                    &mut tx,
                    target,
                    Purpose::Provider,
                    revision,
                    provider.as_bytes(),
                )
                .await?;
            }
            if let Some(url) = route {
                self.put_slot(&mut tx, target, Purpose::Proxy, 0, url)
                    .await?;
                if let Some(id) = saved {
                    self.bind_saved_proxy(&mut tx, target, id).await?;
                }
            }
            tx.commit().await.map_err(|_| Error::Database)?;
            return Ok(Some(target));
        }
        if self
            .stage_api(
                &mut tx,
                op,
                source,
                provider.as_bytes(),
                route.map(ProxyInput::Private),
            )
            .await?
            != ProvisionResult::Created
        {
            return Err(Error::Conflict);
        }
        if let Some(id) = saved {
            self.bind_saved_proxy(&mut tx, source, id).await?;
        }
        if !self.finish_web_source(&mut tx, origin, op, &digest).await? {
            return Ok(None);
        }
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(Some(source))
    }
}
