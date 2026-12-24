//! A distinct MAC-bound read on an approved keep-route edit. Never call
//! prepare_web_edit (it consumes the permit) or the token exchange path.
use super::*;
use crate::vault::files::digest_of;

#[derive(sqlx::FromRow)]
struct Snapshot {
    busy: bool,
    active: bool,
    rejected: bool,
    ciphertext: Option<Vec<u8>>,
    expires_ms: Option<i64>,
}

impl Vault {
    pub(crate) async fn grant_status(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<(Uuid, GrantInfo)> {
        if !upload.grant_status() {
            return Err(Error::Invalid);
        }
        let mut tx = self.begin_web_upload(origin, op, false).await?;
        let target = self.target(&mut tx, origin, op, upload).await?;
        let edit: Option<String> = sqlx::query_scalar(
            "SELECT edit_route FROM relay_hosted.web_source_upload_plan($1,$2,$3,$4)",
        )
        .bind(origin)
        .bind(self.installation)
        .bind(op)
        .bind(upload.verifier_digest().as_ref())
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        if edit.as_deref() != Some("keep") {
            return Err(Error::Stale);
        }
        lock_transaction(&mut tx, false).await?;
        self.verify_marker()?;
        let id = target.source;
        let endpoint = &target.endpoint;
        let slot = self
            .slot(&mut tx, id, Purpose::Provider)
            .await?
            .ok_or(Error::Stale)?;
        let raw = slot.unseal(&self.files, id, Purpose::Provider)?;
        let grant = Grant::parse(id, endpoint, &raw)?;
        grant.check_issuer(&self.grants)?;
        let binding = renewal::Binding::new(id, endpoint, slot.revision, &raw);
        let info = match grant {
            Grant::Device(g) => g.info(),
            Grant::Plan(..) => return Err(Error::Invalid),
            Grant::Partner(_) | Grant::Vertex(_) => {
                let sql = if matches!(grant, Grant::Partner(_)) {
                    "SELECT lease IS NOT NULL AS busy,coalesce(wait_until>clock_timestamp(),false) AS active,
                            rejected,ciphertext,expires_ms FROM relay_hosted.partner_renewals
                     WHERE (installation_id,connection_id,revision)=($1,$2,$3)"
                } else {
                    "SELECT lease IS NOT NULL AS busy,retry_after>clock_timestamp() AS active,
                            false AS rejected,ciphertext,expires_ms FROM relay_hosted.vertex_renewals
                     WHERE (installation_id,connection_id,revision)=($1,$2,$3)"
                };
                let row: Option<Snapshot> = sqlx::query_as(sql)
                    .bind(self.installation)
                    .bind(id)
                    .bind(slot.revision)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|_| Error::Database)?;
                self.snapshot_info(grant, &binding, row)?
            }
        };
        tx.rollback().await.map_err(|_| Error::Database)?;
        Ok((id, info))
    }

    fn snapshot_info(
        &self,
        grant: Grant,
        binding: &renewal::Binding<'_>,
        row: Option<Snapshot>,
    ) -> Result<GrantInfo> {
        let original = match &grant {
            Grant::Partner(g) => g.info(),
            Grant::Vertex(g) => g.info(),
            _ => return Err(Error::Invalid),
        };
        let Some(row) = row else { return Ok(original) };
        if row.busy && (matches!(grant, Grant::Partner(_)) || row.active) {
            return Ok(original.with_renewal_claim(row.active, row.rejected));
        }
        let (frame, ms) = match (row.ciphertext, row.expires_ms) {
            (Some(frame), Some(ms)) if ms > 0 => (frame, ms as u64),
            (None, None) if matches!(grant, Grant::Vertex(_)) => return Ok(original),
            _ => return Err(Error::Storage),
        };
        if let Grant::Partner(old) = grant {
            let key = digest_of(&[b"partner-renewal:v1\0".as_slice(), &binding.key].concat());
            let payload = self.files.open_renewal(&key, ms, &frame)?;
            let (app, _) = self
                .grants
                .partners
                .get(&old.provider())
                .ok_or(Error::Stale)?;
            let current =
                partner::StoredGrant::read(old.provider(), &binding.id.to_string(), ms, &payload)
                    .filter(|g| {
                        g.issued_to(app)
                            && g.capacity() == old.capacity()
                            && g.accepts_hosted_endpoint(binding.endpoint)
                    })
                    .ok_or(Error::Stale)?;
            Ok(current.info())
        } else {
            let _verified = self.files.open_renewal(&binding.key, ms, &frame)?;
            Ok(GrantInfo::renewed_assertion(ms))
        }
    }
}
