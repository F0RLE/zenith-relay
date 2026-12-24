use super::{Error, Files, Purpose, Result, Slot, Vault, lock};
use sqlx::{FromRow, Row};
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(all(test, feature = "statement-metrics-tests"))]
mod timing;

pub(crate) struct SourceSecrets {
    pub(crate) provider: Zeroizing<Vec<u8>>,
    pub(crate) proxy: Option<Zeroizing<Vec<u8>>>,
    pub(crate) proxy_tag: Option<[u8; 32]>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SourceReadError {
    SavedRoute,
    Provider,
    Proxy,
}

impl Slot {
    fn open_revision(
        &self,
        files: &Files,
        id: Uuid,
        purpose: Purpose,
        expected: i64,
    ) -> Result<Zeroizing<Vec<u8>>> {
        if self.revision != expected {
            return Err(Error::Stale);
        }
        self.unseal(files, id, purpose)
    }
}

impl Vault {
    pub async fn read(
        &self,
        id: Uuid,
        purpose: Purpose,
        expected: i64,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let mut tx = lock(&self.pool, false).await?;
        self.verify_marker()?;
        let data = self
            .slot(&mut tx, id, purpose)
            .await?
            .ok_or(Error::Stale)?
            .open_revision(&self.files, id, purpose, expected)?;
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(data)
    }

    /// Check the saved route and read its revisions under a single vault lock.
    pub(crate) async fn read_source(
        &self,
        source: Uuid,
        endpoint: &str,
        provider_revision: i64,
        proxy_revision: Option<i64>,
    ) -> std::result::Result<SourceSecrets, SourceReadError> {
        use SourceReadError::{Provider, Proxy, SavedRoute};

        let mut tx = lock(&self.pool, false).await.map_err(|_| Provider)?;
        // Get a fresh READ COMMITTED snapshot *after* the lock. An allowed
        // route with no slots still returns one row, unlike a route mismatch.
        // The slot key limits this to one row per requested purpose.
        let rows = sqlx::query(
            "SELECT s.purpose, s.revision, s.generation, s.manifest_digest, s.shared_proxy_id
             FROM (SELECT 1 WHERE relay_hosted.source_copy_route($1,$2,$3,$4)) approved
             LEFT JOIN relay_hosted.connection_secret_slots s
               ON s.installation_id=$1 AND s.connection_id=$2
              AND (s.purpose=$5 OR ($4 AND s.purpose=$6))",
        )
        .bind(self.installation)
        .bind(source)
        .bind(endpoint)
        .bind(proxy_revision.is_some())
        .bind(Purpose::Provider.code())
        .bind(Purpose::Proxy.code())
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| SavedRoute)?;
        if rows.is_empty() {
            return Err(SavedRoute);
        }
        self.verify_marker().map_err(|_| Provider)?;
        let open = |purpose: Purpose, revision| {
            let row = rows
                .iter()
                .find(|r| r.try_get::<&str, _>("purpose").ok() == Some(purpose.code()))
                .ok_or(Error::Stale)?;
            Slot::from_row(row)
                .map_err(|_| Error::Database)?
                .open_revision(&self.files, source, purpose, revision)
        };
        let provider = open(Purpose::Provider, provider_revision).map_err(|_| Provider)?;
        let proxy = proxy_revision
            .map(|revision| open(Purpose::Proxy, revision))
            .transpose()
            .map_err(|_| Proxy)?;
        tx.commit().await.map_err(|_| Provider)?;
        // File-provisioned routes can omit the trailing slash. Use the same
        // identity as the saved proxy catalog, without rewriting the slot.
        let proxy_tag = if let Some(raw) = &proxy {
            let url = zenith_relay_core::proxy::parse_proxy_url(
                std::str::from_utf8(raw).map_err(|_| Proxy)?,
            )
            .map_err(|_| Proxy)?;
            let canonical = Zeroizing::new(String::from(url));
            Some(
                self.files
                    .saved_proxy_tag(canonical.as_bytes())
                    .map_err(|_| Proxy)?,
            )
        } else {
            None
        };
        Ok(SourceSecrets {
            provider,
            proxy,
            proxy_tag,
        })
    }
}
