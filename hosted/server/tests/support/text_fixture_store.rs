use super::{Cluster, Config, Vault, db};
use sqlx::{PgExecutor, PgPool};
use std::fs;
use uuid::Uuid;

pub(super) async fn install_roles(cluster: &Cluster, boot: &PgPool) {
    install_inference_role(cluster, boot).await;
    let grants = [
        (
            "route_vault",
            include_str!("../../vault-grants.sql"),
            ":\"vault_role\"",
        ),
        (
            "route_payment",
            include_str!("../../payment-grants.sql"),
            ":\"payment_role\"",
        ),
        (
            "route_qualifier",
            include_str!("../../qualification-grants.sql"),
            ":\"qualification_role\"",
        ),
        (
            "route_image_operator",
            include_str!("../../image-operator-grants.sql"),
            ":\"image_operator_role\"",
        ),
    ];
    cluster.create_logins(boot, &grants.map(|g| g.0)).await;
    for (role, sql, variable) in grants {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.replace(variable, role)))
            .execute(boot)
            .await
            .unwrap();
    }
}

pub(super) async fn install_inference_role(cluster: &Cluster, boot: &PgPool) {
    cluster.create_logins(boot, &["route_worker"]).await;
    apply_inference_grants(boot).await;
}

pub(super) async fn apply_inference_grants(boot: &PgPool) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("../../inference-grants.sql").replace(":\"inference_role\"", "route_worker"),
    ))
    .execute(boot)
    .await
    .unwrap();
}

pub(super) async fn vault(cluster: &Cluster, config: &Config, origin: &str) -> Vault {
    let root = cluster.temp.path().join("vault");
    let file = cluster.temp.path().join("vault-key");
    fs::create_dir(&root).unwrap();
    fs::write(&file, [71; 32]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let pool = db::connect_inference(config, &cluster.dsn("route_vault"))
        .await
        .unwrap();
    Vault::open(&pool, origin, &root, &file).await.unwrap()
}

pub(super) async fn stock(
    db: &PgPool,
    scope: Uuid,
    (source, origin): (Uuid, &str),
    item: Uuid,
    model: &str,
    (input_bytes, output): (i32, i32),
    rates: [&str; 3],
) {
    stock_native(
        db,
        scope,
        (source, &format!("{origin}/v1"), "responses"),
        item,
        model,
        (input_bytes, output),
        rates,
    )
    .await;
}

pub(super) async fn stock_native(
    db: &PgPool,
    scope: Uuid,
    (source, endpoint, wire): (Uuid, &str, &str),
    item: Uuid,
    model: &str,
    (input_bytes, output): (i32, i32),
    rates: [&str; 3],
) {
    sqlx::query(
        "WITH stock AS (
            INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,model,source_label,
                max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until,wire_api)
            VALUES ($1,$2,$3,1,0,false,$4,$5,'Fixture source',$6,$7,1,0,65,now()+interval '30 minutes',$11) RETURNING id,scope_id,model
         ), price AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            SELECT id,1,$8::text::numeric,$9::text::numeric,$10::text::numeric FROM stock RETURNING item
         ) INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,purchase_revision)
         SELECT id,scope_id,model,true,1 FROM stock JOIN price ON id=item",
    ).bind(item).bind(scope).bind(source).bind(endpoint).bind(model).bind(input_bytes)
        .bind(output).bind(rates[0]).bind(rates[1]).bind(rates[2]).bind(wire).execute(db).await.unwrap();
}

pub(super) async fn publish_at<'e>(
    db: impl PgExecutor<'e>,
    item: Uuid,
    revision: i64,
    input: Option<&str>,
    first_live_revision: i64,
    published_at: Option<i64>,
) -> Uuid {
    sqlx::query_scalar(
        "WITH sale AS (
            INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
                max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s,created_at)
            SELECT gen_random_uuid(),id,scope_id,source_id,provider_revision,base_url,model,$2,max_input_bytes,max_output_tokens,
                tokens_per_byte,overhead_tokens,coalesce($3::text::numeric,3),.40,5,close_after_s,
                coalesce(to_timestamp($5::bigint::double precision),now())
            FROM relay_hosted.text_inventory WHERE id=$1 RETURNING id
         ) UPDATE relay_hosted.text_model_rules SET enabled=true,last_offer=(SELECT id FROM sale),first_live_revision=$4
         WHERE id=$1 RETURNING last_offer",
    )
    .bind(item)
    .bind(revision)
    .bind(input)
    .bind(first_live_revision)
    .bind(published_at)
    .fetch_one(db)
    .await
    .unwrap()
}
