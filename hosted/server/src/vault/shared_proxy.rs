use super::{Error, Files, Purpose, Result, Vault};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(sqlx::FromRow)]
struct ProxyCopyBinding {
    proxy_id: Uuid,
    route_tag: Vec<u8>,
    generation: Option<Uuid>,
    manifest_digest: Option<Vec<u8>>,
}

impl ProxyCopyBinding {
    fn require_tag(&self, tag: &ring::hmac::Tag) -> Result<()> {
        if !bool::from(tag.as_ref().ct_eq(&self.route_tag)) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn active_frame(&self) -> Result<Option<SharedProxyFrame>> {
        match (self.generation, self.manifest_digest.as_deref()) {
            (Some(generation), Some(digest)) => Ok(Some(SharedProxyFrame {
                proxy_id: self.proxy_id,
                generation,
                digest: digest.try_into().map_err(|_| Error::Storage)?,
            })),
            (None, None) => Ok(None),
            _ => Err(Error::Storage),
        }
    }
}

struct SharedProxyFrame {
    proxy_id: Uuid,
    generation: Uuid,
    digest: [u8; 32],
}

impl SharedProxyFrame {
    fn unseal(&self, files: &Files) -> Result<Zeroizing<Vec<u8>>> {
        // Live shared slots are immutable at revision 1.
        files.unseal(
            self.proxy_id,
            Purpose::Proxy,
            1,
            self.generation,
            &self.digest,
        )
    }
}

/// Authenticated frame and route retained within the locked copy transaction.
pub(super) struct ReusedProxy {
    frame: SharedProxyFrame,
    url: Zeroizing<Vec<u8>>,
}

impl ReusedProxy {
    pub(super) fn url(&self) -> &[u8] {
        &self.url
    }
}

impl Vault {
    async fn proxy_copy_binding(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        device: Uuid,
        binding: Uuid,
    ) -> Result<Option<ProxyCopyBinding>> {
        sqlx::query_as(
            "SELECT p.proxy_id,p.route_tag,s.generation,s.manifest_digest
             FROM relay_hosted.desktop_copy_proxies p LEFT JOIN LATERAL (
                 SELECT generation,manifest_digest FROM relay_hosted.connection_secret_slots
                 WHERE (installation_id,shared_proxy_id)=(p.installation_id,p.proxy_id)
                 AND generation IS NOT NULL LIMIT 1
             ) s ON true
             WHERE (p.installation_id,p.device_id,p.binding_id)=($1,$2,$3)",
        )
        .bind(self.installation)
        .bind(device)
        .bind(binding)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)
    }

    pub(super) async fn has_active_proxy_copy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        device: Uuid,
        binding: Uuid,
    ) -> Result<bool> {
        Ok(self
            .proxy_copy_binding(tx, device, binding)
            .await?
            .is_some_and(|row| row.generation.is_some()))
    }

    /// Load and authenticate a reused frame under the exclusive vault lock.
    pub(super) async fn reuse_proxy_copy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        device: Uuid,
        binding: Uuid,
    ) -> Result<ReusedProxy> {
        let stored = self
            .proxy_copy_binding(tx, device, binding)
            .await?
            .ok_or(Error::Conflict)?;
        let frame = stored.active_frame()?.ok_or(Error::Conflict)?;
        let url = frame.unseal(&self.files)?;
        stored.require_tag(&self.files.proxy_binding_tag(device, binding, &url)?)?;
        Ok(ReusedProxy { frame, url })
    }

    pub(super) async fn link_reused_proxy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        source: Uuid,
        proxy: &ReusedProxy,
    ) -> Result<()> {
        self.link_proxy_frame(tx, source, &proxy.frame).await
    }

    /// Store or reuse an uploaded route in the exclusively locked copy transaction.
    pub(super) async fn attach_uploaded_proxy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        source: Uuid,
        device: Uuid,
        binding: Uuid,
        url: &[u8],
    ) -> Result<()> {
        let tag = self.files.proxy_binding_tag(device, binding, url)?;
        let proxy_id = match self.proxy_copy_binding(tx, device, binding).await? {
            Some(stored) => {
                stored.require_tag(&tag)?;
                let proxy_id = stored.proxy_id;
                if let Some(frame) = stored.active_frame()? {
                    let saved = frame.unseal(&self.files)?;
                    if !bool::from(saved.as_slice().ct_eq(url)) {
                        return Err(Error::Conflict);
                    }
                    return self.link_proxy_frame(tx, source, &frame).await;
                }
                proxy_id
            }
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
        let generation = Uuid::new_v4();
        let digest = self
            .seal_generation(tx, proxy_id, Purpose::Proxy, 1, generation, url)
            .await?;
        self.link_proxy_frame(
            tx,
            source,
            &SharedProxyFrame {
                proxy_id,
                generation,
                digest,
            },
        )
        .await
    }

    async fn link_proxy_frame(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        source: Uuid,
        frame: &SharedProxyFrame,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO relay_hosted.connection_secret_slots
             (installation_id,connection_id,purpose,revision,generation,manifest_digest,shared_proxy_id)
             VALUES ($1,$2,'proxy',1,$3,$4,$5)",
        )
        .bind(self.installation)
        .bind(source)
        .bind(frame.generation)
        .bind(frame.digest.as_slice())
        .bind(frame.proxy_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        Ok(())
    }
}
