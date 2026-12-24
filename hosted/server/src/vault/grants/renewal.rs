//! A worker may lose its local cache or exit while exchanging a signed
//! assertion. Coordinate the exchange across vault readers, not HTTP workers.
//! Neither a database connection nor a vault transaction spans provider I/O.
use super::{Cached, Error, Grant, RENEW_AHEAD, Result, Vault, unix_time_ms, vertex};
use crate::vault::{files::digest_of, lock};
use std::time::Duration;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(super) struct Binding<'a> {
    pub(super) id: Uuid,
    pub(super) endpoint: &'a str,
    pub(super) revision: i64,
    pub(super) key: [u8; 32],
}

enum Claim {
    Issue(Uuid),
    Reuse(Cached),
    Wait,
}

impl<'a> Binding<'a> {
    pub(super) fn new(id: Uuid, endpoint: &'a str, revision: i64, raw: &[u8]) -> Self {
        let key = digest_of(
            &[
                id.as_bytes().as_slice(),
                &revision.to_be_bytes(),
                &digest_of(endpoint.as_bytes()),
                &digest_of(raw),
            ]
            .concat(),
        );
        Self {
            id,
            endpoint,
            revision,
            key,
        }
    }

    async fn claim(&self, vault: &Vault) -> Result<Claim> {
        let lease = Uuid::new_v4();
        let now = unix_time_ms();
        let mut tx = lock(&vault.pool, false).await?;
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM relay_hosted.connection_secret_slots
             WHERE (installation_id,connection_id,purpose,revision)=($1,$2,'provider',$3)
             AND generation IS NOT NULL) AND relay_hosted.source_copy_route($1,$2,$4,false)",
        )
        .bind(vault.installation)
        .bind(self.id)
        .bind(self.revision)
        .bind(self.endpoint)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        if !current {
            return Err(Error::Stale);
        }
        let claimed = sqlx::query(
            "INSERT INTO relay_hosted.vertex_renewals AS r
             (installation_id,connection_id,revision,lease,retry_after)
             VALUES ($1,$2,$3,$4,clock_timestamp()+interval '30 seconds')
             ON CONFLICT (installation_id,connection_id) DO UPDATE
             SET lease=EXCLUDED.lease,retry_after=EXCLUDED.retry_after
             WHERE r.revision=$3 AND r.retry_after<=clock_timestamp()
                AND coalesce(r.expires_ms,0)<=$5",
        )
        .bind(vault.installation)
        .bind(self.id)
        .bind(self.revision)
        .bind(lease)
        .bind((now + RENEW_AHEAD) as i64)
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Database)?
        .rows_affected();
        if claimed == 1 {
            tx.commit().await.map_err(|_| Error::Database)?;
            return Ok(Claim::Issue(lease));
        }
        let (active, frame, expires): (bool, Option<Vec<u8>>, Option<i64>) = sqlx::query_as(
            "SELECT lease IS NOT NULL,ciphertext,expires_ms FROM relay_hosted.vertex_renewals
             WHERE (installation_id,connection_id,revision)=($1,$2,$3)",
        )
        .bind(vault.installation)
        .bind(self.id)
        .bind(self.revision)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Database)?
        .ok_or(Error::Stale)?;
        tx.commit().await.map_err(|_| Error::Database)?;
        if let (Some(frame), Some(expires)) = (frame, expires)
            && expires > (unix_time_ms() + RENEW_AHEAD) as i64
        {
            let expires = expires as u64;
            return Ok(Claim::Reuse(Cached {
                token: vault.files.open_renewal(&self.key, expires, &frame)?,
                expires,
                retry_at: 0,
            }));
        }
        if active {
            Ok(Claim::Wait)
        } else {
            Err(Error::Storage)
        }
    }

    async fn finish(&self, vault: &Vault, lease: Uuid, result: Result<Cached>) -> Result<Cached> {
        let (frame, expires) = match &result {
            Ok(c) => (
                Some(vault.files.seal_renewal(&self.key, c.expires, &c.token)?),
                Some(c.expires as i64),
            ),
            Err(_) => (None, None),
        };
        // Replacing or revoking the grant invalidates the row in the same
        // transaction. An abandoned lease can never publish over a newer one.
        let changed = sqlx::query(
            "UPDATE relay_hosted.vertex_renewals SET lease=NULL,
             ciphertext=$5,expires_ms=$6,
             retry_after=CASE WHEN $5 IS NULL THEN retry_after ELSE clock_timestamp() END
             WHERE (installation_id,connection_id,revision,lease)=($1,$2,$3,$4)
             AND retry_after>clock_timestamp()
             AND relay_hosted.source_copy_route($1,$2,$7,false)",
        )
        .bind(vault.installation)
        .bind(self.id)
        .bind(self.revision)
        .bind(lease)
        .bind(frame)
        .bind(expires)
        .bind(self.endpoint)
        .execute(&vault.pool)
        .await
        .map_err(|_| Error::Database)?
        .rows_affected();
        if changed != 1 {
            return Err(Error::Stale);
        }
        result
    }

    pub(super) async fn access(
        &self,
        vault: &Vault,
        raw: &[u8],
        exchange: impl AsyncFnOnce(vertex::StoredGrant) -> Result<vertex::StoredGrant>,
    ) -> Result<Zeroizing<String>> {
        let slot = vault.grants.cell(self.key).await?;
        let mut cache = slot.lock().await;
        let now = unix_time_ms();
        if cache.expires > now.saturating_add(RENEW_AHEAD) {
            return Ok(cache.token.clone());
        }
        if cache.retry_at > now {
            return Err(Error::Storage);
        }
        let Grant::Vertex(vertex) = Grant::parse(self.id, self.endpoint, raw)? else {
            return Err(Error::Invalid);
        };
        let source = self.id.to_string();
        let extract = |g: &vertex::StoredGrant| -> Result<Cached> {
            Ok(Cached {
                token: Zeroizing::new(g.token(&source).ok_or(Error::Stale)?.to_owned()),
                expires: g.expires_at_ms(),
                retry_at: 0,
            })
        };
        if vertex.expires_at_ms() > now.saturating_add(RENEW_AHEAD) {
            *cache = extract(&vertex)?;
            return Ok(cache.token.clone());
        }
        let mut delay = 50;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        *cache = loop {
            match self.claim(vault).await? {
                Claim::Wait if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    delay = (delay * 2).min(500);
                }
                Claim::Wait => return Err(Error::Storage),
                Claim::Reuse(c) => break c,
                Claim::Issue(lease) => {
                    cache.retry_at = unix_time_ms().saturating_add(30_000);
                    let result = exchange(*vertex).await.and_then(|fresh| extract(&fresh));
                    break self.finish(vault, lease, result).await?;
                }
            }
        };
        Ok(cache.token.clone())
    }
}
