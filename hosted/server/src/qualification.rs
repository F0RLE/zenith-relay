//! Explicit operator check. Reading the catalog or publishing a draft never runs this operation.
mod catalog;
pub mod images;
mod stream;

use crate::{db, inference, outbound::OutboundPolicy, vault::Vault};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::PgPool;
use std::{fs::File, future::Future, net::Ipv4Addr, path::Path, pin::Pin, time::Duration};
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::{
    ClaimError, HOSTED_TEXT_BODY_BYTES, HostedAttempt, HostedBodyBinding, HostedDispatchAuthority,
    HostedTerminalKind, HostedTextRequest, HostedTextRuntime, hosted_has_text, hosted_probe_body,
    hosted_text_path,
};
use zenith_relay_core::{ProviderSource, WireApi, bounded_read, is_hosted_model_id};

const CHECK_INPUT: &str = "Reply with OK.";

fn probe_output_cap(wire: WireApi, approved: i32) -> i32 {
    // Gemini's default thinking can use the output budget before emitting text.
    approved.min(if wire == WireApi::Gemini { 2048 } else { 64 })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    id: Uuid,
    scope: Uuid,
    source: Uuid,
    source_label: String,
    endpoint: String,
    model: String,
    provider_revision: i64,
    proxy_revision: i64,
    uses_proxy: bool,
    max_input_bytes: i32,
    max_output_tokens: i32,
    tokens_per_byte: i32,
    overhead_tokens: i32,
    close_after_s: i32,
    valid_for_s: i32,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CheckProfile {
    Stream(stream::Profile),
    Json(Profile),
}

#[derive(Serialize)]
struct BoundProfile<'a> {
    #[serde(flatten)]
    profile: &'a Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    direct_ipv4: Option<Ipv4Addr>,
}

struct Authorization {
    pool: PgPool,
    origin: String,
    profile: Profile,
    direct_ipv4: Option<Ipv4Addr>,
    web: bool,
}
impl Authorization {
    async fn step(&self, step: &str) -> Result<String, &'static str> {
        let p = &self.profile;
        let binding = sqlx::types::Json(BoundProfile {
            profile: p,
            direct_ipv4: self.direct_ipv4,
        });
        if self.web {
            return sqlx::query_scalar("SELECT relay_hosted.step_web_model_check($1,$2,$3)")
                .bind(&self.origin)
                .bind(binding)
                .bind(step)
                .fetch_one(&self.pool)
                .await
                .map_err(|_| "qualification store unavailable");
        }
        sqlx::query_scalar("SELECT relay_hosted.text_check_step($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(&self.origin)
            .bind(p.scope)
            .bind(p.id)
            .bind(p.source)
            .bind(p.provider_revision)
            .bind(p.proxy_revision)
            .bind(p.uses_proxy)
            .bind(binding)
            .bind(step)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| "qualification store unavailable")
    }

    async fn observe_catalog(&self, models: Vec<String>) -> bool {
        // The observation budget must not change eligibility for a model check.
        let Some(ids) = catalog::bounded_ids(models) else {
            return true;
        };
        sqlx::query_scalar("SELECT relay_hosted.record_web_source_catalog($1,$2,$3)")
            .bind(&self.origin)
            .bind(sqlx::types::Json(BoundProfile {
                profile: &self.profile,
                direct_ipv4: self.direct_ipv4,
            }))
            .bind(ids)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false)
    }
}

struct CatalogClaim<'a> {
    authority: &'a Authorization,
    source: &'a ProviderSource,
    client: &'a reqwest::Client,
}

impl HostedDispatchAuthority for CatalogClaim<'_> {
    fn claim<'a>(
        &'a self,
        a: &'a HostedAttempt,
    ) -> Pin<Box<dyn Future<Output = Result<(), ClaimError>> + Send + 'a>> {
        Box::pin(async move {
            let authority = self.authority;
            if a.request_id != authority.profile.id.to_string()
                || a.model_id != authority.profile.model
                || a.source_id != authority.profile.source.to_string()
            {
                return Err(ClaimError::Denied);
            }
            db::closed_setup(&authority.pool, &authority.origin)
                .await
                .map_err(|_| ClaimError::Unconfirmed)?;
            match authority.step("claim").await.as_deref() {
                Ok("claimed") => {}
                Ok("busy") => return Err(ClaimError::Busy),
                Ok(_) => return Err(ClaimError::Denied),
                Err(_) => return Err(ClaimError::Unconfirmed),
            }
            // Include the upstream catalog read in the same bounded check permit.
            let observed = tokio::time::timeout(
                Duration::from_secs(25),
                zenith_relay_core::observed_hosted_models(self.client, self.source),
            )
            .await;
            let Ok(Ok(models)) = observed else {
                let _ = authority.step("release").await;
                return Err(ClaimError::Denied);
            };
            let model_observed = models.contains(&authority.profile.model);
            let current = !authority.web || authority.observe_catalog(models).await;
            if !current || !model_observed {
                let _ = authority.step("release").await;
                return Err(ClaimError::Denied);
            }
            Ok(())
        })
    }
}
pub struct Scope<'a> {
    pool: &'a PgPool,
    origin: &'a str,
    id: Uuid,
}
impl Scope<'_> {
    pub fn id(&self) -> Uuid {
        self.id
    }
}

async fn check_role(pool: &PgPool, origin: &str, web: bool) -> Result<(), &'static str> {
    db::closed_setup(pool, origin).await?;
    let permitted:bool=sqlx::query_scalar("SELECT NOT has_schema_privilege('relay_hosted','CREATE') AND NOT has_database_privilege(current_database(),'CREATE')
        AND has_function_privilege('relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text)','EXECUTE')
        AND has_function_privilege('relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet)','EXECUTE')
        AND has_function_privilege('relay_hosted.text_stream_check(text,uuid,uuid,uuid,text)','EXECUTE')
        AND (NOT $1 OR (has_function_privilege('relay_hosted.take_web_model_check(text)','EXECUTE')
        AND has_function_privilege('relay_hosted.step_web_model_check(text,jsonb,text)','EXECUTE')
        AND has_function_privilege('relay_hosted.finish_web_model_check(text,uuid)','EXECUTE')
        AND has_function_privilege('relay_hosted.record_web_source_catalog(text,jsonb,text[])','EXECUTE')
        AND has_function_privilege('relay_hosted.take_web_catalog_refresh(text,uuid[])','EXECUTE')
        AND has_function_privilege('relay_hosted.finish_web_catalog_refresh(text,uuid,text[])','EXECUTE')))
        AND NOT EXISTS(SELECT FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace AND has_function_privilege(oid,'EXECUTE')
        AND proname NOT IN ('record_text_check','text_check_step','text_check_scope','text_stream_check',
        'take_web_model_check','step_web_model_check','finish_web_model_check','record_web_source_catalog',
        'take_web_catalog_refresh','finish_web_catalog_refresh'))
        AND NOT EXISTS(SELECT FROM pg_class WHERE relnamespace='relay_hosted'::regnamespace AND relkind IN ('r','v')
        AND (has_table_privilege(oid,'DELETE,TRUNCATE,TRIGGER') OR has_any_column_privilege(oid,'INSERT,UPDATE,REFERENCES')
        OR (relname NOT IN ('closed_installation','_sqlx_migrations') AND has_any_column_privilege(oid,'SELECT'))))")
        .bind(web).fetch_one(pool).await.map_err(|_|"cannot verify qualification role")?;
    if !permitted || !crate::inference::local_origin(origin) {
        return Err("restricted local qualification role required");
    }
    Ok(())
}

pub async fn scope<'a>(pool: &'a PgPool, origin: &'a str) -> Result<Scope<'a>, &'static str> {
    check_role(pool, origin, false).await?;
    let id = sqlx::query_scalar::<_, Option<Uuid>>("SELECT relay_hosted.text_check_scope($1)")
        .bind(origin)
        .fetch_one(pool)
        .await
        .map_err(|_| "qualification scope unavailable")?
        .ok_or("active tester scope required")?;
    Ok(Scope { pool, origin, id })
}

fn read_profile<T: DeserializeOwned>(
    path: &Path,
    max_bytes: u64,
    unreadable: &'static str,
    invalid: &'static str,
) -> Result<T, &'static str> {
    let file = File::open(path).map_err(|_| unreadable)?;
    let bytes = bounded_read::read_bytes(file, max_bytes).map_err(|error| match error {
        bounded_read::Error::TooLarge => invalid,
        bounded_read::Error::Io(_) => unreadable,
    })?;
    serde_json::from_slice(&bytes).map_err(|_| invalid)
}

pub async fn check(
    scope: Scope<'_>,
    vault: &Vault,
    file: &Path,
    outbound_policy: &OutboundPolicy,
) -> Result<(), &'static str> {
    let spec = match read_profile(
        file,
        8192,
        "cannot read qualification profile",
        "invalid qualification profile",
    )? {
        CheckProfile::Stream(profile) => {
            return stream::check(scope, vault, profile, outbound_policy).await;
        }
        CheckProfile::Json(profile) => profile,
    };
    check_json(scope, vault, spec, outbound_policy, false).await
}

// Claim once; a dead worker never puts a possibly sent check back on the queue.
pub async fn watch(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    outbound_policy: &OutboundPolicy,
    refresh_sources: &[Uuid],
) -> Result<(), &'static str> {
    if !origin.starts_with("https://") {
        return Err("web model checks require local HTTPS");
    }
    check_role(pool, origin, true).await?;
    let mut next_catalog_pass = tokio::time::Instant::now();
    loop {
        let profile: Option<sqlx::types::Json<Profile>> =
            sqlx::query_scalar("SELECT relay_hosted.take_web_model_check($1)")
                .bind(origin)
                .fetch_one(pool)
                .await
                .map_err(|_| "model check queue unavailable")?;
        let Some(sqlx::types::Json(profile)) = profile else {
            if tokio::time::Instant::now() >= next_catalog_pass {
                catalog::refresh_one(pool, origin, vault, outbound_policy, refresh_sources).await?;
                next_catalog_pass = tokio::time::Instant::now() + Duration::from_secs(5);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        let id = profile.id;
        let scope = Scope {
            pool,
            origin,
            id: profile.scope,
        };
        let _ = check_json(scope, vault, profile, outbound_policy, true).await;
        sqlx::query("SELECT relay_hosted.finish_web_model_check($1,$2)")
            .bind(origin)
            .bind(id)
            .execute(pool)
            .await
            .map_err(|_| "cannot acknowledge model check")?;
    }
}

async fn check_json(
    scope: Scope<'_>,
    vault: &Vault,
    spec: Profile,
    outbound_policy: &OutboundPolicy,
    web: bool,
) -> Result<(), &'static str> {
    let Scope {
        pool,
        origin,
        id: approved,
    } = scope;
    let p = &spec;
    if p.scope != approved
        || [p.id, p.source].iter().any(Uuid::is_nil)
        || !is_hosted_model_id(&p.model)
        || p.source_label.trim() != p.source_label
        || p.source_label.is_empty()
        || if web {
            p.source_label.encode_utf16().count() > 80
        } else {
            p.source_label.len() > 96
        }
        || p.source_label.chars().any(char::is_control)
        || p.provider_revision < 1
        || p.proxy_revision < 0
        || p.uses_proxy && p.proxy_revision == 0
        || !valid_bounds(
            p.max_input_bytes,
            p.max_output_tokens,
            p.tokens_per_byte,
            p.overhead_tokens,
        )
        || !(65..=3600).contains(&p.close_after_s)
        || !(60..=86400).contains(&p.valid_for_s)
    {
        return Err("invalid qualification profile");
    }
    let direct_ipv4 = outbound_policy
        .text_route(p.source, &p.endpoint, p.uses_proxy)?
        .direct_ipv4();
    let authority = Authorization {
        pool: pool.clone(),
        origin: origin.into(),
        profile: spec,
        direct_ipv4,
        web,
    };
    match authority.step("prepare").await?.as_str() {
        "done" => return Ok(()),
        "prepared" => (),
        _ => return Err("check unavailable or previous send unconfirmed"),
    }
    let p = &authority.profile;
    let route = outbound_policy.text_route(p.source, &p.endpoint, p.uses_proxy)?;
    let wire = route.wire_api();
    let path = hosted_text_path(wire, &p.model, false).ok_or("invalid qualification model")?;
    let (source, client) = inference::source(
        vault,
        p.source,
        p.provider_revision,
        p.uses_proxy.then_some(p.proxy_revision),
        Some(&p.model),
        &route,
    )
    .await?;
    let engine = HostedTextRuntime::new(source.clone(), client.clone())
        .map_err(|_| "invalid qualification route")?;
    let output_cap = probe_output_cap(wire, p.max_output_tokens);
    let body = serde_json::to_vec(&hosted_probe_body(
        wire,
        &p.model,
        CHECK_INPUT,
        output_cap,
        false,
    ))
    .unwrap();
    let incoming = axum::http::Request::post(path)
        .body(body.as_slice())
        .unwrap();
    let probe = HostedTextRequest::parse(incoming.uri(), &body).ok_or("invalid probe body")?;
    let attempt = HostedAttempt {
        workspace_id: p.scope.to_string(),
        key_id: p.id.to_string(),
        request_id: p.id.to_string(),
        attempt_id: p.id.to_string(),
        source_id: p.source.to_string(),
        model_id: p.model.clone(),
        wire_api: wire,
        authority_revision: 1,
        tariff_revision: 1,
        bound_micro_usd: 0,
        body_binding: HostedBodyBinding::from_bytes(&body),
        max_input_bytes: p.max_input_bytes as usize,
        max_output_tokens: output_cap as u32,
        gemini_cache: None,
    };
    let reply = engine
        .execute(
            &attempt,
            incoming,
            &CatalogClaim {
                authority: &authority,
                source: &source,
                client: &client,
            },
        )
        .await
        .map_err(|_| "model check not confirmed")?;
    if reply.kind != HostedTerminalKind::Completed
        || !valid_usage(
            reply.usage.billable(),
            probe.input_bytes,
            p.tokens_per_byte,
            p.overhead_tokens,
            output_cap,
        )
        || !hosted_has_text(wire, &reply.body)
    {
        return Err("model check outside approved profile");
    }
    let ok:bool=sqlx::query_scalar("SELECT relay_hosted.record_text_check($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17::text::inet)")
        .bind(origin).bind(p.scope).bind(p.id).bind(p.source).bind(p.provider_revision).bind(p.proxy_revision).bind(p.uses_proxy)
        .bind(&p.endpoint).bind(&p.model).bind(&p.source_label).bind(p.max_input_bytes).bind(p.max_output_tokens)
        .bind(p.tokens_per_byte).bind(p.overhead_tokens).bind(p.close_after_s).bind(p.valid_for_s)
        .bind(direct_ipv4.map(|ip| ip.to_string())).fetch_one(pool).await.map_err(|_|"cannot record route evidence")?;
    if ok {
        Ok(())
    } else {
        Err("scope, source state or credential changed during check")
    }
}

fn valid_usage(
    counts: [Option<i64>; 3],
    input_bytes: usize,
    tokens_per_byte: i32,
    overhead: i32,
    output_cap: i32,
) -> bool {
    let [Some(input), Some(_), Some(output)] = counts else {
        return false;
    };
    (1..=i64::from(input_bytes as i32 * tokens_per_byte + overhead)).contains(&input)
        && (1..=i64::from(output_cap)).contains(&output)
}

pub(crate) fn valid_bounds(bytes: i32, output: i32, multiplier: i32, overhead: i32) -> bool {
    let limit = HOSTED_TEXT_BODY_BYTES as i32;
    (CHECK_INPUT.len() as i32..=limit).contains(&bytes)
        && (1..=1_000_000).contains(&output)
        && (1..=16).contains(&multiplier)
        && (0..=65536).contains(&overhead)
        && bytes * multiplier <= limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_read_distinguishes_unreadable_oversized_and_malformed_input() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("profile.json");
        let read = || read_profile::<serde_json::Value>(&path, 2, "unreadable", "invalid");
        assert_eq!(read(), Err("unreadable"));
        std::fs::write(&path, b"{}").unwrap();
        assert_eq!(read(), Ok(serde_json::json!({})));
        std::fs::write(&path, b"{} ").unwrap();
        assert_eq!(read(), Err("invalid"));
        std::fs::write(&path, b"{]").unwrap();
        assert_eq!(read(), Err("invalid"));
    }

    #[test]
    fn admitted_size_and_token_estimate_have_separate_bounds() {
        let limit = HOSTED_TEXT_BODY_BYTES as i32;
        assert!(valid_bounds(limit, 1_000_000, 1, 65_536));
        assert!(valid_bounds(limit / 16, 32768, 16, 0));
        assert!(!valid_bounds(limit / 16 + 1, 32768, 16, 0));
        assert!(!valid_bounds(limit + 1, 32768, 1, 0));
        assert!(!valid_bounds(i32::MAX, 32768, i32::MAX, 0));
    }
}
