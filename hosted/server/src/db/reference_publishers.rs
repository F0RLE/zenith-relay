use super::*;
use std::{collections::BTreeMap, fs::File, path::Path};
use zenith_relay_core::{
    bounded_read, is_hosted_model_id,
    model_metadata::{MAX_MODELS_DEV_JSON_BYTES, ModelMetadataCatalog, ModelMetadataCatalogLoader},
    pricing::CatalogStatus,
};

fn publisher_pairs(
    metadata: &ModelMetadataCatalog,
) -> Result<BTreeMap<String, String>, &'static str> {
    let mut publishers = metadata.reference_publishers();
    publishers.retain(|model, publisher| {
        is_hosted_model_id(model)
            && (1..=64).contains(&publisher.len())
            && publisher != "other"
            && publisher.as_bytes()[0].is_ascii_alphanumeric()
            && publisher
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
    });
    if !(1..=100_000).contains(&publishers.len()) {
        return Err("reference publisher count is out of range");
    }
    Ok(publishers)
}

const LIMIT: u64 = MAX_MODELS_DEV_JSON_BYTES as u64;

fn check_catalog_file(path: &Path) -> Result<(), &'static str> {
    if !path
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() <= LIMIT)
    {
        return Err("expected a regular reference metadata file up to 64 MiB");
    }
    Ok(())
}

fn read_reference(path: &Path) -> Result<ModelMetadataCatalog, &'static str> {
    check_catalog_file(path)?;
    let mut source = String::new();
    let file = File::open(path).map_err(|_| "cannot read reference metadata")?;
    bounded_read::read_to_string(file, LIMIT, &mut source).map_err(|error| match error {
        bounded_read::Error::TooLarge => "reference metadata exceeds 64 MiB",
        bounded_read::Error::Io(_) => "cannot read reference metadata",
    })?;
    ModelMetadataCatalog::from_models_dev_json(&source)
        .map_err(|_| "invalid model reference metadata")
}

fn cached_publisher_pairs(path: &Path) -> Result<BTreeMap<String, String>, &'static str> {
    const INVALID: &str = "invalid model reference cache";
    check_catalog_file(path)?;
    let loader = ModelMetadataCatalogLoader::open(path).map_err(|_| INVALID)?;
    let snapshot = loader.snapshot();
    if snapshot.revision.is_none()
        || snapshot
            .sources
            .keys()
            .any(|source| loader.auxiliary_status(source) == CatalogStatus::Error)
    {
        return Err(INVALID);
    }
    publisher_pairs(&snapshot)
}

pub async fn import_catalog_publishers(
    pool: &PgPool,
    origin: &str,
    path: &Path,
) -> Result<usize, &'static str> {
    let publishers = publisher_pairs(&read_reference(path)?)?;
    replace_publishers(pool, origin, publishers).await
}

pub async fn import_cached_catalog_publishers(
    pool: &PgPool,
    origin: &str,
    path: &Path,
) -> Result<usize, &'static str> {
    let publishers = cached_publisher_pairs(path)?;
    replace_publishers(pool, origin, publishers).await
}

/// Local schema-owner operation. Commit only publisher identities, never
/// reference prices, endpoints, capabilities or credentials.
async fn replace_publishers(
    pool: &PgPool,
    origin: &str,
    publishers: BTreeMap<String, String>,
) -> Result<usize, &'static str> {
    const FAILED: &str =
        "cannot import publishers; use the migration role for the unfenced installation";
    closed_setup(pool, origin).await?;
    let mut tx = pool.begin().await.map_err(|_| FAILED)?;
    let installation: Uuid = sqlx::query_scalar(
        "SELECT h.id FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
         WHERE h.public_origin=$1 AND s.restore_operation IS NULL FOR SHARE OF h,s",
    )
    .bind(origin)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| FAILED)?;
    sqlx::query(
        "SELECT 1 FROM relay_hosted.model_display_layout WHERE installation_id=$1 FOR UPDATE",
    )
    .bind(installation)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| FAILED)?;
    let count = publishers.len();
    let (models, names): (Vec<_>, Vec<_>) = publishers.into_iter().unzip();
    let changed = sqlx::query(
        "INSERT INTO relay_hosted.reference_publishers AS p(installation_id,model,publisher)
         SELECT $1,n.model,n.publisher FROM unnest($2::text[],$3::text[]) n(model,publisher)
         ON CONFLICT (installation_id,model) DO UPDATE SET publisher=excluded.publisher
         WHERE p.publisher<>excluded.publisher",
    )
    .bind(installation)
    .bind(&models)
    .bind(&names)
    .execute(&mut *tx)
    .await
    .map_err(|_| FAILED)?
    .rows_affected();
    let removed = sqlx::query(
        "DELETE FROM relay_hosted.reference_publishers p WHERE p.installation_id=$1 AND NOT (p.model=ANY($2))",
    )
    .bind(installation)
    .bind(models)
    .execute(&mut *tx)
    .await
    .map_err(|_| FAILED)?
    .rows_affected();
    if changed + removed > 0 {
        sqlx::query("UPDATE relay_hosted.model_display_layout SET revision=revision+1 WHERE installation_id=$1")
            .bind(installation)
            .execute(&mut *tx)
            .await
            .map_err(|_| FAILED)?;
    }
    tx.commit().await.map_err(|_| FAILED)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reference_projection_uses_only_registered_identities() {
        let metadata = ModelMetadataCatalog::from_models_dev_json(
            r#"{"openai/synthetic":{"name":"Synthetic"},
                "x-ai/gpt-looking":{"name":"Other model"},
                "first/shared":{"name":"First"},
                "second/shared":{"name":"Second"}}"#,
        )
        .unwrap();
        let pairs = publisher_pairs(&metadata).unwrap();
        assert_eq!(pairs["synthetic"], "openai");
        assert_eq!(pairs["openai/synthetic"], "openai");
        assert_eq!(pairs["gpt-looking"], "xai");
        assert_eq!(pairs["first/shared"], "first");
        assert_eq!(pairs["second/shared"], "second");
        for unregistered in ["shared", "gateway/synthetic", "gpt-unknown"] {
            assert!(!pairs.contains_key(unregistered));
        }
        assert!(publisher_pairs(&ModelMetadataCatalog::empty()).is_err());
    }

    #[test]
    fn imports_cached_publishers_but_rejects_a_corrupt_source() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let payload = json!({"anthropic/synthetic": {"name": "Synthetic"}});
        let hash = ring::digest::digest(
            &ring::digest::SHA256,
            &serde_json::to_vec(&payload).unwrap(),
        );
        let mut cache = json!({
            "format": "zenith-relay-merged-model-metadata-cache",
            "schemaVersion": 2,
            "sources": {
                "models_dev": {
                    "sourceUrl": zenith_relay_core::model_metadata::MODELS_DEV_SOURCE_URL,
                    "revision": format!("sha256:{}", hex::encode(hash.as_ref())),
                    "fetchedAtMs": 1,
                    "stale": true,
                    "payload": payload
                }
            }
        });
        let write =
            |cache: &serde_json::Value| std::fs::write(file.path(), cache.to_string()).unwrap();
        write(&cache);
        let pairs = cached_publisher_pairs(file.path()).unwrap();
        assert_eq!(pairs["synthetic"], "anthropic");
        assert_eq!(pairs["anthropic/synthetic"], "anthropic");

        cache["sources"]["openrouter"] = json!({"payload": {}});
        write(&cache);
        assert_eq!(
            cached_publisher_pairs(file.path()),
            Err("invalid model reference cache")
        );
    }
}
