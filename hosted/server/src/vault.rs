//! Private connection storage. Only the transfer worker accepts browser source secrets.
mod files;
mod grants;
pub(crate) use files::{new_private_snapshot, read_private, safe_path, write_private};
mod provision;
mod read;
mod recovery;
mod saved_proxies;
mod shared_proxy;
mod source_copy;
mod source_intake;
mod web_upload;
pub(crate) use files::read_operator_key;
pub use provision::{ImportRoute, ProvisionResult};
pub(crate) use read::SourceReadError;
pub use recovery::{backup, check_restore, restore_archive, seed_recovery};
pub(crate) use saved_proxies::ProxyImport;
pub(crate) use web_upload::WebUpload;

use files::Files;
use sqlx::{PgPool, Postgres, Transaction};
use std::path::Path;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug)]
pub enum Purpose {
    Provider = 1,
    Proxy = 2,
}

impl Purpose {
    fn code(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Proxy => "proxy",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Database,
    Bind,
    Role,
    Storage,
    ProviderUnavailable,
    GrantRejected,
    RenewalUnconfirmed,
    RecoverySeedRequired,
    Stale,
    Invalid,
    Conflict,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::Database => "vault database unavailable",
            Self::Bind => "vault binding could not be committed",
            Self::Role => "a separate vault database role is required",
            Self::Storage => "vault key or protected storage unavailable",
            Self::ProviderUnavailable => "provider authorization temporarily unavailable",
            Self::GrantRejected => "provider grant rejected; sign in again",
            Self::RenewalUnconfirmed => "provider renewal unconfirmed; sign in again",
            Self::RecoverySeedRequired => "vault recovery archive needs seeding in maintenance",
            Self::Stale => "secret revision is no longer current",
            Self::Invalid => "invalid secret or revision",
            Self::Conflict => "source or operation already belongs to a different import",
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

#[derive(sqlx::FromRow)]
struct Slot {
    revision: i64,
    generation: Option<Uuid>,
    manifest_digest: Option<Vec<u8>>,
    shared_proxy_id: Option<Uuid>,
}

impl Slot {
    fn unseal(&self, files: &Files, id: Uuid, purpose: Purpose) -> Result<Zeroizing<Vec<u8>>> {
        let (Some(generation), Some(digest)) = (self.generation, self.manifest_digest.as_deref())
        else {
            return Err(Error::Stale);
        };
        files.unseal(
            self.shared_proxy_id.unwrap_or(id),
            purpose,
            self.revision,
            generation,
            digest,
        )
    }
}

#[derive(Clone)]
pub struct Vault {
    files: Files,
    pool: PgPool,
    installation: Uuid,
    marker: [u8; 32],
    grants: std::sync::Arc<grants::Issuers>,
}

async fn lock(pool: &PgPool, exclusive: bool) -> Result<Transaction<'_, Postgres>> {
    let mut tx = pool.begin().await.map_err(|_| Error::Database)?;
    lock_transaction(&mut tx, exclusive).await?;
    Ok(tx)
}

async fn lock_transaction(tx: &mut Transaction<'_, Postgres>, exclusive: bool) -> Result<()> {
    // One advisory namespace for bind, staging/commit, readers and orphan collection.
    let query = if exclusive {
        "SELECT pg_advisory_xact_lock(98653249, 1)"
    } else {
        "SELECT pg_advisory_xact_lock_shared(98653249, 1)"
    };
    sqlx::query(query)
        .execute(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
    Ok(())
}

impl Vault {
    pub(crate) fn storage_root(&self) -> &Path {
        &self.files.root
    }

    #[cfg(test)]
    pub(crate) async fn local_fixture(
        cluster: &crate::test_cluster::Cluster,
        admin: &PgPool,
        origin: &str,
    ) -> Self {
        cluster.create_logins(admin, &["test_vault"]).await;
        let grants = include_str!("../vault-grants.sql").replace(":\"vault_role\"", "test_vault");
        sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
            .execute(admin)
            .await
            .unwrap();
        let key = cluster.temp.path().join("key");
        let root = cluster.temp.path().join("vault");
        std::fs::create_dir(&root).unwrap();
        files::write_private(&key, &[91; 32], atomicwrites::DisallowOverwrite).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let db = PgPool::connect(&cluster.dsn("test_vault")).await.unwrap();
        Self::open(&db, origin, &root, &key).await.unwrap()
    }

    pub async fn open(pool: &PgPool, origin: &str, root: &Path, key: &Path) -> Result<Self> {
        crate::db::closed_setup(pool, origin)
            .await
            .map_err(|_| Error::Database)?;
        let mut tx = lock(pool, true).await?;
        let privileged: bool = sqlx::query_scalar(
            "SELECT has_schema_privilege('relay_hosted','CREATE') OR
                has_database_privilege(current_database(),'CREATE') OR
                has_function_privilege('relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint)','EXECUTE') OR
                has_function_privilege('relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea)','EXECUTE') OR
                has_function_privilege('relay_hosted.complete_first_owner_login(text,bytea,bytea)','EXECUTE') OR
                has_function_privilege('relay_hosted.owner_login_context(text)','EXECUTE') OR
                has_function_privilege('relay_hosted.post_verified_payment(uuid,text,text,text,bigint)','EXECUTE') OR
                has_any_column_privilege('relay_hosted.admin_credentials','SELECT') OR
                has_table_privilege('relay_hosted.connection_secret_slots','DELETE, TRUNCATE') OR
                has_any_column_privilege('relay_hosted.source_grant_capacity','UPDATE') OR
                has_table_privilege('relay_hosted.source_grant_capacity','DELETE, TRUNCATE') OR
                has_table_privilege('relay_hosted.partner_renewals','DELETE, TRUNCATE') OR
                has_column_privilege('relay_hosted.partner_renewals','revision','UPDATE') OR
                has_table_privilege('relay_hosted.vault_bindings','DELETE, TRUNCATE') OR
                has_any_column_privilege('relay_hosted.vault_bindings','UPDATE') OR
                has_column_privilege('relay_hosted.vault_recovery_frames','ciphertext','SELECT') OR
                has_any_column_privilege('relay_hosted.vault_recovery_frames','UPDATE') OR
                has_table_privilege('relay_hosted.vault_recovery_frames','DELETE, TRUNCATE') OR
                has_column_privilege('relay_hosted.connection_secret_slots','shared_proxy_id','UPDATE') OR
                has_any_column_privilege('relay_hosted.desktop_copy_proxies','UPDATE') OR
                has_table_privilege('relay_hosted.desktop_copy_proxies','DELETE, TRUNCATE') OR
                has_table_privilege('relay_hosted.static_source_provisions','UPDATE, DELETE, TRUNCATE')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Role)?;
        if privileged {
            return Err(Error::Role);
        }
        let installation = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM relay_hosted.installations WHERE singleton AND public_origin=$1",
        )
        .bind(origin)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        let known = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT marker_digest FROM relay_hosted.vault_bindings WHERE installation_id=$1 AND key_version=1",
        ).bind(installation).fetch_optional(&mut *tx).await.map_err(|_| Error::Database)?;
        let files = Files::open(root, key, installation)?;
        let digest = files.bind_marker(known.as_deref())?;
        if known.is_none() {
            let frame = files.verified_marker(&digest)?;
            recovery::record_frame(&mut tx, installation, &digest, &frame).await?;
            sqlx::query("INSERT INTO relay_hosted.vault_bindings (installation_id,key_version,marker_digest) VALUES ($1,1,$2)")
                .bind(installation).bind(digest.as_slice()).execute(&mut *tx).await.map_err(|_| Error::Bind)?;
        } else {
            let covered: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT FROM relay_hosted.vault_recovery_frames
                     WHERE (installation_id,manifest_digest)=($1,$2)
                 ) AND NOT EXISTS (
                     SELECT FROM relay_hosted.connection_secret_slots s
                     WHERE s.installation_id=$1 AND s.generation IS NOT NULL AND NOT EXISTS (
                         SELECT FROM relay_hosted.vault_recovery_frames f
                         WHERE (f.installation_id,f.manifest_digest)=(s.installation_id,s.manifest_digest)
                     )
                 )",
            )
            .bind(installation)
            .bind(digest.as_slice())
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| Error::Database)?;
            if !covered {
                return Err(Error::RecoverySeedRequired);
            }
        }
        tx.commit().await.map_err(|_| Error::Bind)?;
        Ok(Self {
            files,
            pool: pool.clone(),
            installation,
            marker: digest,
            grants: Default::default(),
        })
    }

    pub(crate) async fn storage_binding_ready(&self, origin: &str) -> bool {
        crate::db::storage_ready(
            &self.pool,
            origin,
            Some((self.installation, self.marker.as_slice())),
        )
        .await
    }

    pub(crate) fn storage_marker_ready(&self) -> bool {
        self.verify_marker().is_ok()
    }

    fn verify_marker(&self) -> Result<()> {
        self.files.verify_marker(&self.marker)
    }

    async fn slot(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        purpose: Purpose,
    ) -> Result<Option<Slot>> {
        sqlx::query_as(
            "SELECT revision,generation,manifest_digest,shared_proxy_id FROM relay_hosted.connection_secret_slots
            WHERE installation_id=$1 AND connection_id=$2 AND purpose=$3",
        )
        .bind(self.installation)
        .bind(id)
        .bind(purpose.code())
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)
    }

    pub async fn add_from_file(&self, id: Uuid, purpose: Purpose, file: &Path) -> Result<i64> {
        let input = files::new_slot_input(file, &self.files.root)?;
        self.put(id, purpose, 0, &input).await
    }

    /// Expect zero only for a new slot. A revoked slot cannot be resurrected.
    pub async fn put(&self, id: Uuid, purpose: Purpose, expected: i64, data: &[u8]) -> Result<i64> {
        if expected < 0 || id.is_nil() {
            return Err(Error::Invalid);
        }
        let mut tx = lock(&self.pool, true).await?;
        self.verify_marker()?;
        let next = self.put_slot(&mut tx, id, purpose, expected, data).await?;
        // An ambiguous commit must not delete either candidate generation.
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(next)
    }

    async fn put_slot(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        purpose: Purpose,
        expected: i64,
        data: &[u8],
    ) -> Result<i64> {
        let next = expected.checked_add(1).ok_or(Error::Invalid)?;
        match self.slot(tx, id, purpose).await? {
            None if expected == 0 => (),
            Some(slot)
                if expected == slot.revision
                    && slot.generation.is_some()
                    && slot.shared_proxy_id.is_none() => {}
            _ => return Err(Error::Stale),
        }
        self.write_private_slot(tx, id, purpose, next, data).await?;
        Ok(next)
    }

    // The caller checked the slot under the exclusive vault lock.
    async fn write_private_slot(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        purpose: Purpose,
        revision: i64,
        data: &[u8],
    ) -> Result<()> {
        let generation = Uuid::new_v4();
        let digest = self
            .seal_generation(tx, id, purpose, revision, generation, data)
            .await?;
        let changed = sqlx::query("INSERT INTO relay_hosted.connection_secret_slots
            (installation_id,connection_id,purpose,revision,generation,manifest_digest) VALUES ($1,$2,$3,$4,$5,$6)
            ON CONFLICT (installation_id,connection_id,purpose) DO UPDATE SET revision=EXCLUDED.revision,
                generation=EXCLUDED.generation,manifest_digest=EXCLUDED.manifest_digest
            WHERE connection_secret_slots.revision=EXCLUDED.revision-1
                AND connection_secret_slots.generation IS NOT NULL
                AND connection_secret_slots.shared_proxy_id IS NULL")
            .bind(self.installation).bind(id).bind(purpose.code()).bind(revision).bind(generation)
            .bind(digest.as_slice()).execute(&mut **tx).await.map_err(|_| Error::Database)?;
        if changed.rows_affected() != 1 {
            return Err(Error::Stale);
        }
        Ok(())
    }

    async fn seal_generation(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        purpose: Purpose,
        revision: i64,
        generation: Uuid,
        data: &[u8],
    ) -> Result<[u8; 32]> {
        let frame = self.files.seal(id, purpose, revision, generation, data)?;
        let digest = files::digest_of(&frame);
        recovery::record_frame(tx, self.installation, &digest, &frame).await?;
        Ok(digest)
    }

    pub async fn revoke(&self, id: Uuid, purpose: Purpose, expected: i64) -> Result<i64> {
        let next = expected.checked_add(1).ok_or(Error::Invalid)?;
        let mut tx = lock(&self.pool, true).await?;
        let changed = sqlx::query(
            "UPDATE relay_hosted.connection_secret_slots SET generation=NULL,
            manifest_digest=NULL, revision=$4 WHERE installation_id=$1 AND connection_id=$2
            AND purpose=$3 AND revision=$5 AND generation IS NOT NULL",
        )
        .bind(self.installation)
        .bind(id)
        .bind(purpose.code())
        .bind(next)
        .bind(expected)
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        if changed.rows_affected() != 1 {
            return Err(Error::Stale);
        }
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(next)
    }

    /// Reclaim unreferenced local files; physical backup retention is managed separately.
    pub async fn collect_unreferenced(&self) -> Result<usize> {
        let mut tx = lock(&self.pool, true).await?;
        self.verify_marker()?;
        let live = sqlx::query_scalar::<_, Uuid>(
            "SELECT DISTINCT generation FROM relay_hosted.connection_secret_slots
            WHERE installation_id=$1 AND generation IS NOT NULL LIMIT 16385",
        )
        .bind(self.installation)
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        if live.len() > 16384 {
            return Err(Error::Storage);
        }
        let live: std::collections::HashSet<_> = live.into_iter().collect();
        let mut removed = 0;
        for id in self.files.candidates()? {
            if !live.contains(&id) {
                std::fs::remove_file(self.files.generation(id)).map_err(|_| Error::Storage)?;
                removed += 1;
            }
        }
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(removed)
    }
}
