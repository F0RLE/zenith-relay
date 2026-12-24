use super::shared_proxy::ReusedProxy;
use super::{Error, Purpose, Result, Vault, files, lock};
use crate::outbound::valid_metered_key;
use sqlx::{Postgres, Transaction};
use std::path::Path;
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

pub enum ImportRoute<T> {
    Direct,
    Proxy(T),
}

pub(super) enum ProxyInput<'a> {
    Private(&'a [u8]),
    SharedUpload {
        device: Uuid,
        binding: Uuid,
        url: &'a [u8],
    },
    Reused(ReusedProxy),
}

impl ProxyInput<'_> {
    fn url(&self) -> &[u8] {
        match self {
            Self::Private(url) | Self::SharedUpload { url, .. } => url,
            Self::Reused(proxy) => proxy.url(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProvisionResult {
    Created,
    PreviouslyCommitted,
}

pub(super) fn normalize_proxy_secret(value: &str) -> Result<Zeroizing<String>> {
    if value.trim() != value {
        return Err(Error::Invalid);
    }
    zenith_relay_core::normalize_proxy_url(value)
        .map(Zeroizing::new)
        .map_err(|_| Error::Invalid)
}

impl Vault {
    pub async fn provision_files(
        &self,
        operation: Uuid,
        source: Uuid,
        provider: &Path,
        route: ImportRoute<&Path>,
    ) -> Result<ProvisionResult> {
        let key = files::new_slot_input(provider, &self.files.root)?;
        let proxy = match route {
            ImportRoute::Direct => None,
            ImportRoute::Proxy(path) => Some(files::new_slot_input(path, &self.files.root)?),
        };
        let route = match proxy.as_ref() {
            Some(p) => ImportRoute::Proxy(p.as_slice()),
            None => ImportRoute::Direct,
        };
        self.provision_api(operation, source, &key, route).await
    }

    /// Store one static provider credential with its explicitly selected route. No network or admission.
    pub async fn provision_api(
        &self,
        operation: Uuid,
        source: Uuid,
        provider: &[u8],
        route: ImportRoute<&[u8]>,
    ) -> Result<ProvisionResult> {
        let proxy = match route {
            ImportRoute::Direct => None,
            ImportRoute::Proxy(bytes) => {
                let value = std::str::from_utf8(bytes).map_err(|_| Error::Invalid)?;
                Some(normalize_proxy_secret(value)?)
            }
        };
        let proxy = proxy.as_ref().map(|p| ProxyInput::Private(p.as_bytes()));
        let mut tx = lock(&self.pool, true).await?;
        self.verify_marker()?;
        let result = self
            .stage_api(&mut tx, operation, source, provider, proxy)
            .await?;
        if result == ProvisionResult::Created {
            tx.commit().await.map_err(|_| Error::Database)?;
        }
        Ok(result)
    }

    /// Caller holds the exclusive vault lock and has verified the storage marker.
    pub(super) async fn stage_api(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        operation: Uuid,
        source: Uuid,
        provider: &[u8],
        proxy: Option<ProxyInput<'_>>,
    ) -> Result<ProvisionResult> {
        if operation.is_nil() || source.is_nil() || !valid_metered_key(provider) {
            return Err(Error::Invalid);
        }
        self.stage_validated(tx, operation, source, provider, proxy)
            .await
    }

    /// Only the static-key validator and the issuer-bound grant writer can
    /// reach this shared encrypted-slot and idempotency transaction.
    pub(super) async fn stage_validated(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        operation: Uuid,
        source: Uuid,
        provider: &[u8],
        proxy: Option<ProxyInput<'_>>,
    ) -> Result<ProvisionResult> {
        let tag = self.files.provision_tag(
            operation,
            source,
            provider,
            proxy.as_ref().map(ProxyInput::url),
        )?;
        let prior = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT payload_tag FROM relay_hosted.static_source_provisions
             WHERE installation_id=$1 AND operation_id=$2",
        )
        .bind(self.installation)
        .bind(operation)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        if let Some(prior) = prior {
            return if bool::from(tag.as_ref().ct_eq(&prior)) {
                Ok(ProvisionResult::PreviouslyCommitted)
            } else {
                Err(Error::Conflict)
            };
        }
        // Even a direct import must reject an unrelated or revoked proxy slot.
        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM relay_hosted.connection_secret_slots
             WHERE (installation_id,connection_id)=($1,$2))",
        )
        .bind(self.installation)
        .bind(source)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        if occupied {
            return Err(Error::Conflict);
        }
        match &proxy {
            Some(ProxyInput::Private(url)) => {
                self.write_private_slot(tx, source, Purpose::Proxy, 1, url)
                    .await?;
            }
            Some(ProxyInput::SharedUpload {
                device,
                binding,
                url,
            }) => {
                self.attach_uploaded_proxy(tx, source, *device, *binding, url)
                    .await?;
            }
            Some(ProxyInput::Reused(proxy)) => {
                self.link_reused_proxy(tx, source, proxy).await?;
            }
            None => (),
        }
        self.write_private_slot(tx, source, Purpose::Provider, 1, provider)
            .await?;
        sqlx::query(
            "INSERT INTO relay_hosted.static_source_provisions
             (installation_id,operation_id,source_id,proxied,payload_tag) VALUES ($1,$2,$3,$4,$5)",
        )
        .bind(self.installation)
        .bind(operation)
        .bind(source)
        .bind(proxy.is_some())
        .bind(tag.as_ref())
        .execute(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        Ok(ProvisionResult::Created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_secret_normalizes_supported_urls_without_trimming_the_input() {
        let canonical = "http://proxy.example:8080/";
        for value in ["proxy.example:8080", canonical] {
            assert!(normalize_proxy_secret(value).is_ok_and(|url| url.as_str() == canonical));
        }
        for value in [
            "",
            " proxy.example:8080",
            "proxy.example:8080\n",
            "socks5://proxy.example:8080",
        ] {
            assert!(matches!(normalize_proxy_secret(value), Err(Error::Invalid)));
        }
    }
}
