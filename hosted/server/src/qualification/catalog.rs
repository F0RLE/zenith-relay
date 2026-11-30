//! Background discovery uses the saved route and never claims generation.
use super::{Duration, OutboundPolicy, PgPool, Uuid, Vault, inference};
use serde::Deserialize;
use zenith_relay_core::{is_hosted_model_id, observed_hosted_models};

#[derive(Deserialize)]
struct Lease {
    lease: Uuid,
    source: Uuid,
    endpoint: String,
    provider_revision: i64,
    proxy_revision: i64,
    uses_proxy: bool,
}

pub(super) fn bounded_ids(mut ids: Vec<String>) -> Option<Vec<String>> {
    ids.retain(|id| is_hosted_model_id(id));
    ids.sort_unstable();
    ids.dedup();
    (ids.len() <= 128).then_some(ids)
}

pub(super) async fn refresh_one(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    policy: &OutboundPolicy,
    ids: &[Uuid],
) -> Result<(), &'static str> {
    let lease: Option<sqlx::types::Json<Lease>> =
        sqlx::query_scalar("SELECT relay_hosted.take_web_catalog_refresh($1,$2)")
            .bind(origin)
            .bind(ids)
            .fetch_one(pool)
            .await
            .map_err(|_| "catalog refresh claim unavailable")?;
    let Some(sqlx::types::Json(lease)) = lease else {
        return Ok(());
    };
    let models = tokio::time::timeout(Duration::from_secs(25), observe(vault, policy, &lease))
        .await
        .ok()
        .flatten();
    sqlx::query("SELECT relay_hosted.finish_web_catalog_refresh($1,$2,$3)")
        .bind(origin)
        .bind(lease.lease)
        .bind(models)
        .execute(pool)
        .await
        .map_err(|_| "catalog refresh completion unavailable")?;
    Ok(())
}

async fn observe(vault: &Vault, policy: &OutboundPolicy, lease: &Lease) -> Option<Vec<String>> {
    let route = policy
        .text_route(lease.source, &lease.endpoint, lease.uses_proxy)
        .ok()?;
    let (source, client) = inference::source(
        vault,
        lease.source,
        lease.provider_revision,
        lease.uses_proxy.then_some(lease.proxy_revision),
        None,
        &route,
    )
    .await
    .ok()?;
    bounded_ids(observed_hosted_models(&client, &source).await.ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_only_distinct_valid_ids_and_preserves_exact_case() {
        let mut ids = vec!["model".into(); 129];
        ids.extend([" invalid".into(), "Model".into(), "provider/A:fast".into()]);
        assert_eq!(
            bounded_ids(ids).unwrap(),
            ["Model", "model", "provider/A:fast"]
        );
        let ids = |count| (0..count).map(|i| format!("model-{i}")).collect();
        assert_eq!(bounded_ids(ids(128)).unwrap().len(), 128);
        assert_eq!(bounded_ids(ids(129)), None);
    }
}
