//! Single-use refresh across processes. Persist a claim before sending;
//! never retry a rotating token if a worker dies or loses the reply.
use super::{
    Application, Error, Grant, Provider, RENEW_AHEAD, Result, Vault,
    partner::{MuseRejection, PENDING_MUSE_KEY, RenewalError, StoredGrant},
    renewal::Binding,
};
use crate::vault::{files::digest_of, lock};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;
use zenith_relay_core::unix_time_ms;
use zeroize::Zeroizing;

type Snapshot = (Option<Vec<u8>>, Option<i64>);

enum Claim {
    Cached,
    Wait,
    Snapshot(Option<Uuid>, Snapshot),
}

#[derive(sqlx::FromRow)]
struct Pending {
    busy: bool,
    waiting: bool,
    rejected: bool,
    frame: Option<Vec<u8>>,
    expires_ms: Option<i64>,
}

impl Vault {
    /// Replace the exact rejected child with its sealed parent, not a new
    /// connection. No provider I/O under the row lock, no prompt retry.
    pub(crate) async fn reject_muse(
        &self,
        id: Uuid,
        endpoint: &str,
        revision: i64,
        rejected: MuseRejection,
    ) -> Result<()> {
        let raw = self
            .read_source(id, endpoint, revision, None)
            .await
            .map_err(|_| Error::Stale)?;
        let Grant::Partner(original) = Grant::parse(id, endpoint, &raw.provider)? else {
            return Err(Error::Invalid);
        };
        let (app, _) = self
            .grants
            .partners
            .get(&Provider::MuseCode)
            .ok_or(Error::Stale)?;
        let binding = Binding::new(id, endpoint, revision, &raw.provider);
        let key = digest_of(&[b"partner-renewal:v1\0".as_slice(), &binding.key].concat());
        let mut tx = lock(&self.pool, false).await?;
        let row: Option<Snapshot> = sqlx::query_as(
            "SELECT ciphertext,expires_ms FROM relay_hosted.partner_renewals
             WHERE (installation_id,connection_id,revision)=($1,$2,$3) FOR UPDATE",
        )
        .bind(self.installation)
        .bind(id)
        .bind(revision)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        let existing = row.is_some();
        let current = match row {
            Some((Some(frame), Some(ms))) => {
                let payload = self.files.open_renewal(&key, ms as u64, &frame)?;
                StoredGrant::read(Provider::MuseCode, &id.to_string(), ms as u64, &payload)
                    .filter(|g| g.capacity() == original.capacity())
                    .ok_or(Error::Stale)?
            }
            None => *original,
            _ => return Err(Error::Stale),
        };
        if !current.issued_to(app) || !current.accepts_hosted_endpoint(endpoint) {
            return Err(Error::Stale);
        }
        let pending = rejected.defer(current).ok_or(Error::Stale)?;
        let frame = self.files.seal_renewal(
            &key,
            PENDING_MUSE_KEY,
            &pending.encode().map_err(|_| Error::Storage)?,
        )?;
        let saved = sqlx::query(
            "INSERT INTO relay_hosted.partner_renewals AS r
                (installation_id,connection_id,revision,ciphertext,expires_ms)
             SELECT $1,$2,$3,$4,$5 FROM relay_hosted.connection_secret_slots
             WHERE (installation_id,connection_id,purpose,revision)=($1,$2,'provider',$3)
               AND generation IS NOT NULL AND relay_hosted.source_copy_route($1,$2,$6,false)
             ON CONFLICT (installation_id,connection_id) DO UPDATE
               SET ciphertext=EXCLUDED.ciphertext,expires_ms=EXCLUDED.expires_ms
             WHERE r.revision=$3 AND r.lease IS NULL AND $7",
        )
        .bind(self.installation)
        .bind(id)
        .bind(revision)
        .bind(frame)
        .bind(PENDING_MUSE_KEY as i64)
        .bind(endpoint)
        .bind(existing)
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        if saved.rows_affected() != 1 {
            return Err(Error::Stale);
        }
        tx.commit().await.map_err(|_| Error::Database)
    }
}

impl Binding<'_> {
    async fn claim_partner(
        &self,
        vault: &Vault,
        cached_until: u64,
        renewable: bool,
        initial_due: bool,
    ) -> Result<Claim> {
        let mut tx = lock(&vault.pool, false).await?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM relay_hosted.connection_secret_slots s
              JOIN relay_hosted.source_grant_capacity g USING (installation_id,connection_id,purpose)
              WHERE (s.installation_id,s.connection_id,s.purpose,s.revision)=($1,$2,'provider',$3)
                AND s.generation IS NOT NULL AND g.included)
             AND relay_hosted.source_copy_route($1,$2,$4,false)",
        )
        .bind(vault.installation).bind(self.id).bind(self.revision).bind(self.endpoint)
        .fetch_one(&mut *tx).await.map_err(|_| Error::Database)?;
        if !active {
            return Err(Error::Stale);
        }
        let now = unix_time_ms();
        if cached_until > now + RENEW_AHEAD {
            tx.commit().await.map_err(|_| Error::Database)?;
            return Ok(Claim::Cached);
        }
        let lease = Uuid::new_v4();
        let row: Option<Snapshot> = sqlx::query_as(
            "INSERT INTO relay_hosted.partner_renewals AS r
                (installation_id,connection_id,revision,lease,wait_until)
                SELECT $1,$2,$3,$4,clock_timestamp()+interval '60 seconds' WHERE $6
                 AND ($7 OR EXISTS (SELECT FROM relay_hosted.partner_renewals
                    WHERE (installation_id,connection_id,revision)=($1,$2,$3)))
             ON CONFLICT (installation_id,connection_id) DO UPDATE SET
                lease=EXCLUDED.lease,wait_until=EXCLUDED.wait_until
             WHERE r.revision=$3 AND r.lease IS NULL
               AND r.expires_ms<=$5 AND (r.wait_until IS NULL OR r.wait_until<=clock_timestamp())
             RETURNING ciphertext,expires_ms",
        )
        .bind(vault.installation)
        .bind(self.id)
        .bind(self.revision)
        .bind(lease)
        .bind((now + RENEW_AHEAD) as i64)
        .bind(renewable)
        .bind(initial_due)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        let claim = if let Some(snapshot) = row {
            Claim::Snapshot(Some(lease), snapshot)
        } else {
            let row: Option<Pending> = sqlx::query_as(
                    "SELECT lease IS NOT NULL AS busy,coalesce(wait_until>clock_timestamp(),false) AS waiting,
                            rejected,CASE WHEN lease IS NULL THEN ciphertext END AS frame,expires_ms
                     FROM relay_hosted.partner_renewals
                     WHERE (installation_id,connection_id,revision)=($1,$2,$3)",
                )
                .bind(vault.installation)
                .bind(self.id)
                .bind(self.revision)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| Error::Database)?;
            // An expired parent cannot mint another child. If nothing was
            // ever minted here, the original child may still be valid.
            let Some(row) = row else {
                if renewable && initial_due {
                    return Err(Error::Stale);
                }
                return Ok(Claim::Snapshot(None, (None, None)));
            };
            match (row.busy, row.waiting) {
                (true, true) => Claim::Wait,
                (true, false) if row.rejected => return Err(Error::GrantRejected),
                (true, false) => return Err(Error::RenewalUnconfirmed),
                (false, true) => return Err(Error::ProviderUnavailable),
                (false, false) => Claim::Snapshot(None, (row.frame, row.expires_ms)),
            }
        };
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(claim)
    }

    async fn publish_partner(
        &self,
        vault: &Vault,
        lease: Uuid,
        frame: Vec<u8>,
        expires: u64,
        retry: bool,
    ) -> Result<()> {
        let saved = sqlx::query(
            "UPDATE relay_hosted.partner_renewals SET lease=NULL,ciphertext=$5,expires_ms=$6,
                wait_until=CASE WHEN $8 THEN clock_timestamp()+interval '30 seconds' END
             WHERE (installation_id,connection_id,revision,lease)=($1,$2,$3,$4)
             AND relay_hosted.source_copy_route($1,$2,$7,false)",
        )
        .bind(vault.installation)
        .bind(self.id)
        .bind(self.revision)
        .bind(lease)
        .bind(frame)
        .bind(expires as i64)
        .bind(self.endpoint)
        .bind(retry)
        .execute(&vault.pool)
        .await
        .map_err(|_| Error::Database)?;
        if saved.rows_affected() != 1 {
            return Err(Error::Stale);
        }
        Ok(())
    }

    pub(super) async fn partner_access(
        &self,
        vault: &Vault,
        original: &StoredGrant,
        app: &Application,
        exchange: impl AsyncFnOnce(StoredGrant) -> std::result::Result<StoredGrant, RenewalError>,
    ) -> Result<Zeroizing<String>> {
        let source = self.id.to_string();
        if !original.issued_to(app) || !original.has_renewal() {
            return Err(Error::Stale);
        }
        // Never accept an assertion cache entry as a rotating grant.
        let key = digest_of(&[b"partner-renewal:v1\0".as_slice(), &self.key].concat());
        let slot = vault.grants.cell(key).await?;
        let mut cache = slot.lock().await;
        // Another reader can retire an unexpired Muse child after a 401/403.
        // Its snapshot must win over both the local cache and original slot.
        let cached_until = if original.provider() == Provider::MuseCode {
            0
        } else {
            cache.expires
        };
        let initial_due = original.provider() != Provider::MuseCode
            || original.expires_at_ms() <= unix_time_ms().saturating_add(RENEW_AHEAD);
        // Independent readers wait for a committed result, never for a lease
        // to expire. Neither the sleep nor the exchange holds a DB connection.
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut delay = Duration::from_millis(50);
        let (lease, (frame, expires)) = loop {
            match self
                .claim_partner(vault, cached_until, original.can_renew(), initial_due)
                .await?
            {
                Claim::Cached => return Ok(cache.token.clone()),
                Claim::Snapshot(lease, snapshot) => break (lease, snapshot),
                Claim::Wait if Instant::now() < deadline => {
                    tokio::time::sleep_until((Instant::now() + delay).min(deadline)).await;
                    delay = (delay * 2).min(Duration::from_millis(500));
                }
                Claim::Wait => return Err(Error::ProviderUnavailable),
            }
        };
        let (payload, expires) = match (frame, expires) {
            (Some(frame), Some(ms)) if ms > 0 => (
                vault.files.open_renewal(&key, ms as u64, &frame)?,
                ms as u64,
            ),
            (None, None) if lease.is_some() || !initial_due || !original.can_renew() => (
                original.encode().map_err(|_| Error::Storage)?,
                original.expires_at_ms(),
            ),
            _ => return Err(Error::Storage),
        };
        let mut grant = StoredGrant::read(app.provider, &source, expires, &payload)
            .filter(|g| {
                g.issued_to(app)
                    && g.capacity() == original.capacity()
                    && g.accepts_hosted_endpoint(self.endpoint)
            })
            .ok_or(Error::Stale)?;
        if let Some(lease) = lease {
            let result = match grant.begin_renewal(app) {
                Ok(_marker) => exchange(grant).await,
                Err(_) => Err(RenewalError::Rejected),
            };
            let fresh = match result {
                Ok(fresh) => fresh,
                Err(RenewalError::NotSent) => {
                    // This may be a later generation. Never fall back to the
                    // initial vault credential after a successful rotation.
                    let frame = vault.files.seal_renewal(&key, expires, &payload)?;
                    self.publish_partner(vault, lease, frame, expires, true)
                        .await?;
                    return Err(Error::ProviderUnavailable);
                }
                Err(error) => {
                    // Leave the durable lease in place, including on a failed
                    // write here. Only a fresh login can clear this fence.
                    let rejected = error == RenewalError::Rejected;
                    let outcome = sqlx::query(
                        "UPDATE relay_hosted.partner_renewals SET wait_until=NULL,rejected=$5
                         WHERE (installation_id,connection_id,revision,lease)=($1,$2,$3,$4)",
                    )
                    .bind(vault.installation)
                    .bind(self.id)
                    .bind(self.revision)
                    .bind(lease)
                    .bind(rejected)
                    .execute(&vault.pool)
                    .await
                    .map_err(|_| Error::Database)?;
                    return Err(match (outcome.rows_affected(), rejected) {
                        (1, true) => Error::GrantRejected,
                        (1, false) => Error::RenewalUnconfirmed,
                        _ => Error::Stale,
                    });
                }
            };
            if fresh.expires_at_ms() <= expires
                || fresh.capacity() != original.capacity()
                || !fresh.accepts_hosted_endpoint(self.endpoint)
                || fresh.token(&source, app).is_none()
            {
                return Err(Error::Stale);
            }
            let payload = fresh.encode().map_err(|_| Error::Storage)?;
            let frame = vault
                .files
                .seal_renewal(&key, fresh.expires_at_ms(), &payload)?;
            self.publish_partner(vault, lease, frame, fresh.expires_at_ms(), false)
                .await?;
            grant = fresh;
        }
        cache.token = Zeroizing::new(grant.token(&source, app).ok_or(Error::Stale)?.to_owned());
        cache.expires = grant.expires_at_ms();
        Ok(cache.token.clone())
    }
}
