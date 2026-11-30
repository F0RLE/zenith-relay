use super::{Error, Files, Purpose, lock_transaction};
use sqlx::{PgPool, Postgres, Transaction};
use std::path::Path;
use uuid::Uuid;
use zeroize::Zeroizing;

const DATABASE: &str = "cannot read vault recovery state";
const LIMIT: i64 = 16384;

pub(super) async fn record_frame(
    tx: &mut Transaction<'_, Postgres>,
    installation: Uuid,
    digest: &[u8],
    frame: &[u8],
) -> super::Result<()> {
    sqlx::query(
        "INSERT INTO relay_hosted.vault_recovery_frames (installation_id,manifest_digest,ciphertext)
         VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(installation)
    .bind(digest)
    .bind(frame)
    .execute(&mut **tx)
    .await
    .map_err(|_| Error::Database)?;
    Ok(())
}

/// Verify and copy only referenced, authenticated ciphertext from maintenance.
pub async fn backup(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    root: &Path,
    key: &Path,
    output: &Path,
) -> Result<usize, &'static str> {
    inspect(pool, origin, installation, root, key, Some(output)).await
}

/// Check the restored vault against the fenced database without binding a marker.
pub async fn check_restore(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    root: &Path,
    key: &Path,
) -> Result<usize, &'static str> {
    inspect(pool, origin, installation, root, key, None).await
}

/// Seed a pre-archive vault without modifying the live files or slot revisions.
pub async fn seed_recovery(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    root: &Path,
    key: &Path,
) -> Result<usize, &'static str> {
    let (mut tx, snapshot) = snapshot(pool, origin, installation, Mode::Seed).await?;
    let files = Files::open(root, key, installation).map_err(Error::message)?;
    let marker = files
        .verified_marker(&snapshot.marker)
        .map_err(Error::message)?;
    record_frame(&mut tx, installation, &snapshot.marker, &marker)
        .await
        .map_err(Error::message)?;
    for row in &snapshot.generations {
        let bytes = row.verified(&files).map_err(Error::message)?;
        record_frame(&mut tx, installation, &row.manifest_digest, &bytes)
            .await
            .map_err(Error::message)?;
    }
    tx.commit()
        .await
        .map_err(|_| "cannot commit vault recovery seed")?;
    Ok(snapshot.generations.len())
}

/// Materialize only the frames referenced at the fenced database's restore point.
pub async fn restore_archive(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    output: &Path,
    key: &Path,
) -> Result<usize, &'static str> {
    let (mut tx, snapshot) = snapshot(pool, origin, installation, Mode::Fenced).await?;
    let files = Files::restore_target(output, key, installation).map_err(Error::message)?;
    let marker = archived_frame(&mut tx, installation, &snapshot.marker).await?;
    files
        .authenticate_marker(&marker, &snapshot.marker)
        .map_err(Error::message)?;
    files.create_restore_dir().map_err(Error::message)?;
    for row in &snapshot.generations {
        let frame = archived_frame(&mut tx, installation, &row.manifest_digest).await?;
        files
            .restore_slot(
                row.subject,
                row.purpose().map_err(Error::message)?,
                row.revision,
                row.generation,
                &row.manifest_digest,
                &frame,
            )
            .map_err(Error::message)?;
    }
    tx.commit().await.map_err(|_| DATABASE)?;
    Files::snapshot_marker(&files.root, &marker).map_err(Error::message)?;
    Ok(snapshot.generations.len())
}

async fn archived_frame(
    tx: &mut Transaction<'_, Postgres>,
    installation: Uuid,
    digest: &[u8],
) -> Result<Vec<u8>, &'static str> {
    sqlx::query_scalar(
        "SELECT ciphertext FROM relay_hosted.vault_recovery_frames
         WHERE (installation_id,manifest_digest)=($1,$2)",
    )
    .bind(installation)
    .bind(digest)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| DATABASE)?
    .ok_or("referenced vault frame is absent from this recovery point")
}

#[derive(sqlx::FromRow)]
struct Generation {
    subject: Uuid,
    purpose: String,
    revision: i64,
    generation: Uuid,
    manifest_digest: Vec<u8>,
}

impl Generation {
    fn purpose(&self) -> super::Result<Purpose> {
        match self.purpose.as_str() {
            "provider" => Ok(Purpose::Provider),
            "proxy" => Ok(Purpose::Proxy),
            _ => Err(Error::Storage),
        }
    }

    fn verified(&self, files: &Files) -> super::Result<Zeroizing<Vec<u8>>> {
        files.verified_slot(
            self.subject,
            self.purpose()?,
            self.revision,
            self.generation,
            &self.manifest_digest,
        )
    }
}

enum Mode {
    Backup,
    Seed,
    Fenced,
}

struct Snapshot {
    marker: [u8; 32],
    generations: Vec<Generation>,
}

async fn snapshot<'a>(
    pool: &'a PgPool,
    origin: &str,
    installation: Uuid,
    mode: Mode,
) -> Result<(Transaction<'a, Postgres>, Snapshot), &'static str> {
    let fenced = matches!(mode, Mode::Fenced);
    let seed = matches!(mode, Mode::Seed);
    let mut tx = pool.begin().await.map_err(|_| DATABASE)?;
    if !seed {
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|_| DATABASE)?;
    }
    lock_transaction(&mut tx, seed)
        .await
        .map_err(Error::message)?;
    if crate::db::installation_schema(&mut *tx, origin).await? != fenced {
        return Err("vault backup or seed needs original maintenance; restore needs a fenced copy");
    }
    let marker: [u8; 32] = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT v.marker_digest FROM relay_hosted.vault_bindings v
         JOIN relay_hosted.installations i ON i.id=v.installation_id
         JOIN relay_hosted.service_control s ON s.installation_id=i.id
         WHERE i.singleton AND i.public_origin=$1 AND i.id=$2 AND v.key_version=1
             AND s.mode='maintenance' AND (s.restore_operation IS NOT NULL)=$3
             AND NOT pg_is_in_recovery()",
    )
    .bind(origin)
    .bind(installation)
    .bind(fenced)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| DATABASE)?
    .ok_or("expected maintenance installation or vault binding missing")?
    .try_into()
    .map_err(|_| DATABASE)?;
    let generations: Vec<Generation> = sqlx::query_as(
        "SELECT DISTINCT coalesce(shared_proxy_id,connection_id) AS subject,
             purpose,revision,generation,manifest_digest
         FROM relay_hosted.connection_secret_slots WHERE installation_id=$1
             AND generation IS NOT NULL LIMIT $2",
    )
    .bind(installation)
    .bind(LIMIT + 1)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| DATABASE)?;
    if generations.len() as i64 > LIMIT {
        return Err("vault snapshot exceeds generation limit");
    }
    Ok((
        tx,
        Snapshot {
            marker,
            generations,
        },
    ))
}

async fn inspect(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    root: &Path,
    key: &Path,
    output: Option<&Path>,
) -> Result<usize, &'static str> {
    let mode = if output.is_some() {
        Mode::Backup
    } else {
        Mode::Fenced
    };
    let (tx, snapshot) = snapshot(pool, origin, installation, mode).await?;
    let files = Files::open(root, key, installation).map_err(Error::message)?;
    let marker = files
        .verified_marker(&snapshot.marker)
        .map_err(Error::message)?;
    let output = output
        .map(|path| files.create_snapshot_dir(path))
        .transpose()
        .map_err(Error::message)?;
    for row in &snapshot.generations {
        let frame = row.verified(&files).map_err(Error::message)?;
        if let Some(output) = &output {
            Files::snapshot_generation(output, row.generation, &frame).map_err(Error::message)?;
        }
    }
    tx.commit().await.map_err(|_| DATABASE)?;
    if let Some(output) = output {
        Files::snapshot_marker(&output, &marker).map_err(Error::message)?;
    }
    Ok(snapshot.generations.len())
}
