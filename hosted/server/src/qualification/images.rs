use crate::{
    db,
    inference::{self, SourceRevisions, SourceRoute, images::wire},
    outbound::OutboundPolicy,
    vault::Vault,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::{net::Ipv4Addr, path::Path};
use uuid::Uuid;

const PROBE_PROMPT: &str = "A single green fern centered on plain white paper.";
const EDIT_PROBE_PROMPT: &str = "Replace the grey side with green, preserving the white side.";

pub struct Operator<'a> {
    pool: &'a PgPool,
    origin: &'a str,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    operation: Uuid,
    #[serde(default, skip_serializing_if = "wire::Action::is_generation")]
    action: wire::Action,
    scope: Uuid,
    source: Uuid,
    model: wire::Model,
    #[serde(default, skip_serializing_if = "wire::Preset::is_square")]
    preset: wire::Preset,
    endpoint: String,
    provider_revision: i64,
    proxy_revision: i64,
    uses_proxy: bool,
    price_micro_usd: i64,
    purchase_bound_micro_usd: i64,
    valid_for_s: u32,
}

impl<'a> Operator<'a> {
    pub async fn open(pool: &'a PgPool, origin: &'a str) -> Result<Self, &'static str> {
        db::closed_setup(pool, origin).await?;
        let permitted: bool = sqlx::query_scalar(
            "SELECT NOT has_schema_privilege('relay_hosted','CREATE') AND NOT has_database_privilege(current_database(),'CREATE')
                AND has_function_privilege('relay_hosted.image_check_step(text,jsonb,inet,text,integer,integer)','EXECUTE')
                AND has_function_privilege('relay_hosted.withdraw_image_generation(text,uuid)','EXECUTE')
                AND has_function_privilege('relay_hosted.record_image_purchase(text,uuid,bigint)','EXECUTE')
                AND NOT EXISTS(SELECT FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace AND has_function_privilege(oid,'EXECUTE')
                    AND proname NOT IN ('image_check_step','withdraw_image_generation','record_image_purchase'))
                AND NOT EXISTS(SELECT FROM pg_class WHERE relnamespace='relay_hosted'::regnamespace AND relkind IN ('r','v','p')
                    AND (has_table_privilege(oid,'DELETE,TRUNCATE,TRIGGER') OR has_any_column_privilege(oid,'INSERT,UPDATE,REFERENCES')
                    OR (relname NOT IN ('closed_installation','_sqlx_migrations') AND has_any_column_privilege(oid,'SELECT'))))",
        ).fetch_one(pool).await.map_err(|_| "cannot verify image operator role")?;
        if !permitted || !inference::local_origin(origin) {
            return Err("restricted local image operator role required");
        }
        Ok(Self { pool, origin })
    }

    pub async fn qualify(
        &self,
        file: &Path,
        vault: &Vault,
        outbound_policy: &OutboundPolicy,
    ) -> Result<Uuid, &'static str> {
        let p: Profile = super::read_profile(
            file,
            4096,
            "cannot read image qualification profile",
            "invalid image qualification profile",
        )?;
        let revisions =
            SourceRevisions::from_profile(p.provider_revision, p.proxy_revision, p.uses_proxy)
                .ok_or("invalid image qualification profile")?;
        if p.operation.is_nil()
            || p.source.is_nil()
            || p.scope.is_nil()
            || p.price_micro_usd <= 0
            || p.purchase_bound_micro_usd <= 0
            || !(60..=86400).contains(&p.valid_for_s)
        {
            return Err("invalid image qualification profile");
        }
        let route = SourceRoute::for_check(outbound_policy, p.source, &p.endpoint, revisions)?;
        let outbound = route.outbound();
        let ip = outbound.direct_ipv4();
        if !p.model.accepts(outbound.endpoint(), ip.is_some()) {
            return Err("image model does not match the approved endpoint");
        }
        let (provider, client) = route.load(vault, None).await?;
        if client.plan.is_some() {
            return Err("image probes require a separate image authorization");
        }
        if client.proxy.is_some() && ip.is_some() {
            return Err("proxied HTTPS approval is text only");
        }
        let client = client.client;
        let reference = if matches!(p.action, wire::Action::Edit) {
            Some(wire::InputImage::probe().map_err(|_| "cannot encode the edit probe")?)
        } else {
            None
        };
        let prompt = if reference.is_some() {
            EDIT_PROBE_PROMPT
        } else {
            PROBE_PROMPT
        };
        let req = p
            .model
            .prepare(&client, &provider, prompt, reference.as_ref(), p.preset)
            .ok_or("cannot prepare the image probe")?;
        let claim = self.step(&p, ip, "claim", None).await?;
        if claim != "claimed" {
            return claim
                .parse()
                .map_err(|_| "probe not authorized, source busy, or operation already attempted");
        }
        let wire::Reply::Image(image) =
            wire::execute(p.model, &client, req, wire::OutputSize::Qualify(p.preset)).await
        else {
            return Err("image probe did not return a completed image at the requested size");
        };
        self.step(&p, ip, "publish", Some(image.dimensions))
            .await?
            .parse()
            .map_err(|_| "image offer not published")
    }

    async fn step(
        &self,
        profile: &Profile,
        ip: Option<Ipv4Addr>,
        action: &str,
        dimensions: Option<wire::Dimensions>,
    ) -> Result<String, &'static str> {
        sqlx::query_scalar("SELECT relay_hosted.image_check_step($1,$2,$3::text::inet,$4,$5,$6)")
            .bind(self.origin)
            .bind(sqlx::types::Json(profile))
            .bind(ip.map(|ip| ip.to_string()))
            .bind(action)
            .bind(dimensions.map(|d| d.width as i32))
            .bind(dimensions.map(|d| d.height as i32))
            .fetch_one(self.pool)
            .await
            .map_err(|_| "image check could not be confirmed")
    }

    pub async fn withdraw(&self, offer: Uuid) -> Result<(), &'static str> {
        let applied: bool =
            sqlx::query_scalar("SELECT relay_hosted.withdraw_image_generation($1,$2)")
                .bind(self.origin)
                .bind(offer)
                .fetch_one(self.pool)
                .await
                .map_err(|_| "image catalog unavailable")?;
        applied
            .then_some(())
            .ok_or("image offer not found in this scope")
    }

    pub async fn record_cost(&self, attempt: Uuid, actual: i64) -> Result<(), &'static str> {
        let applied: bool =
            sqlx::query_scalar("SELECT relay_hosted.record_image_purchase($1,$2,$3)")
                .bind(self.origin)
                .bind(attempt)
                .bind(actual)
                .fetch_one(self.pool)
                .await
                .map_err(|_| "image purchase store unavailable")?;
        applied
            .then_some(())
            .ok_or("image attempt not found or already reconciled at a different amount")
    }
}
