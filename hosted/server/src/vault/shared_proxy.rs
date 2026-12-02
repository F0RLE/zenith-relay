use super::{Error, Purpose, Result, Slot, Vault};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

impl Vault {
    pub(super) async fn active_proxy_copy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        device: Uuid,
        binding: Uuid,
    ) -> Result<Option<Slot>> {
        sqlx::query_as(
            "SELECT s.revision,s.generation,s.manifest_digest,s.shared_proxy_id
             FROM relay_hosted.desktop_copy_proxies p JOIN relay_hosted.connection_secret_slots s
               ON (s.installation_id,s.shared_proxy_id)=(p.installation_id,p.proxy_id)
             WHERE (p.installation_id,p.device_id,p.binding_id)=($1,$2,$3)
             AND s.generation IS NOT NULL LIMIT 1",
        )
        .bind(self.installation)
        .bind(device)
        .bind(binding)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)
    }

    pub(super) async fn read_proxy_copy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        device: Uuid,
        binding: Uuid,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let slot = self
            .active_proxy_copy(tx, device, binding)
            .await?
            .ok_or(Error::Conflict)?;
        let id = slot.shared_proxy_id.ok_or(Error::Conflict)?;
        slot.unseal(&self.files, id, Purpose::Proxy)
    }

    // Called with the exclusive vault lock, in the source-copy transaction.
    pub(super) async fn attach_shared_proxy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        source: Uuid,
        device: Uuid,
        binding: Uuid,
        url: &[u8],
    ) -> Result<()> {
        let tag = self.files.proxy_binding_tag(device, binding, url)?;
        let existing: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
            "SELECT proxy_id,route_tag FROM relay_hosted.desktop_copy_proxies
             WHERE (installation_id,device_id,binding_id)=($1,$2,$3)",
        )
        .bind(self.installation)
        .bind(device)
        .bind(binding)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        let proxy_id = match existing {
            Some((id, expected)) if bool::from(tag.as_ref().ct_eq(&expected)) => id,
            Some(_) => return Err(Error::Conflict),
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO relay_hosted.desktop_copy_proxies
                     (installation_id,device_id,binding_id,proxy_id,route_tag) VALUES ($1,$2,$3,$4,$5)",
                )
                .bind(self.installation)
                .bind(device)
                .bind(binding)
                .bind(id)
                .bind(tag.as_ref())
                .execute(&mut **tx)
                .await
                .map_err(|_| Error::Database)?;
                id
            }
        };
        let active = self.active_proxy_copy(tx, device, binding).await?;
        let (generation, digest) = if let Some(slot) = active {
            let saved = slot.unseal(&self.files, proxy_id, Purpose::Proxy)?;
            if !bool::from(saved.as_slice().ct_eq(url)) {
                return Err(Error::Conflict);
            }
            (
                slot.generation.ok_or(Error::Storage)?,
                slot.manifest_digest.ok_or(Error::Storage)?,
            )
        } else {
            let generation = Uuid::new_v4();
            let digest = self
                .seal_generation(tx, proxy_id, Purpose::Proxy, 1, generation, url)
                .await?;
            (generation, digest.to_vec())
        };
        sqlx::query(
            "INSERT INTO relay_hosted.connection_secret_slots
             (installation_id,connection_id,purpose,revision,generation,manifest_digest,shared_proxy_id)
             VALUES ($1,$2,'proxy',1,$3,$4,$5)",
        )
        .bind(self.installation)
        .bind(source)
        .bind(generation)
        .bind(digest)
        .bind(proxy_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        Ok(())
    }
}
