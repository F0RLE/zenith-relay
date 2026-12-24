//! Explicit operator qualification and a read-only background catalog worker.
pub(crate) mod catalog;
mod health;
pub mod images;
mod probe;
mod stream;

use crate::{
    db,
    inference::{Conversion, Interaction, SourceRevisions, SourceRoute},
    outbound::OutboundPolicy,
    vault::Vault,
};
use probe::{CHECK_INPUT, Mode, TextProbe};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::PgPool;
use std::{fs::File, future::Future, net::Ipv4Addr, path::Path, pin::Pin, time::Duration};
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::{
    ClaimError, HOSTED_TEXT_BODY_BYTES, HostedAttempt, HostedDispatchAuthority,
};
use zenith_relay_core::{CapabilityStatus, ProviderSource, bounded_read, is_hosted_model_id};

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
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    message_features: std::collections::BTreeSet<zenith_relay_core::ProtocolFeature>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conversion: Option<Conversion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interaction: Option<Interaction>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CheckProfile {
    Stream(stream::Profile),
    Json(Box<Profile>),
}

#[derive(Serialize)]
struct BoundProfile<'a> {
    #[serde(flatten)]
    profile: &'a Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    direct_ipv4: Option<Ipv4Addr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxy_ipv4: Option<Ipv4Addr>,
}

struct Authorization<'a> {
    pool: &'a PgPool,
    origin: &'a str,
    profile: &'a Profile,
    direct_ipv4: Option<Ipv4Addr>,
    proxy_ipv4: Option<Ipv4Addr>,
}
impl Authorization<'_> {
    fn binding(&self) -> sqlx::types::Json<BoundProfile<'_>> {
        sqlx::types::Json(BoundProfile {
            profile: self.profile,
            direct_ipv4: self.direct_ipv4,
            proxy_ipv4: self.proxy_ipv4,
        })
    }

    async fn step(&self, step: &str) -> Result<String, &'static str> {
        let p = self.profile;
        sqlx::query_scalar("SELECT relay_hosted.text_check_step($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(self.origin)
            .bind(p.scope)
            .bind(p.id)
            .bind(p.source)
            .bind(p.provider_revision)
            .bind(p.proxy_revision)
            .bind(p.uses_proxy)
            .bind(self.binding())
            .bind(step)
            .fetch_one(self.pool)
            .await
            .map_err(|_| "qualification store unavailable")
    }
}

struct CatalogClaim<'a> {
    authority: &'a Authorization<'a>,
    source: &'a ProviderSource,
    client: &'a crate::outbound::Transport,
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
                || a.wire_api
                    != authority
                        .profile
                        .conversion
                        .as_ref()
                        .map_or(self.source.wire_api, |c| c.client_wire)
            {
                return Err(ClaimError::Denied);
            }
            db::closed_setup(authority.pool, authority.origin)
                .await
                .map_err(|_| ClaimError::Unconfirmed)?;
            match authority.step("claim").await.as_deref() {
                Ok("claimed") => {}
                Ok("busy") => return Err(ClaimError::Busy),
                Ok(_) => return Err(ClaimError::Denied),
                Err(_) => return Err(ClaimError::Unconfirmed),
            }
            // Include the upstream catalog read in the same bounded check permit.
            let observed =
                tokio::time::timeout(Duration::from_secs(25), self.client.catalog(self.source))
                    .await;
            // A shared model list can include models exclusive to another API.
            // Missing endpoint metadata still permits the operator's native probe.
            if let Ok(Ok(catalog)) = observed
                && catalog.models.contains(&a.model_id)
                && !catalog.capabilities.iter().any(|cap| {
                    cap.model_id == a.model_id
                        && cap.upstream_wire_api == self.source.wire_api
                        && cap.status == CapabilityStatus::Unsupported
                })
            {
                return Ok(());
            }
            let _ = authority.step("release").await;
            Err(ClaimError::Denied)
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

async fn check_role(pool: &PgPool, origin: &str, catalog: bool) -> Result<(), &'static str> {
    crate::config::parse_origin(origin)?;
    db::closed_setup(pool, origin).await?;
    let permitted:bool=sqlx::query_scalar("SELECT NOT has_schema_privilege('relay_hosted','CREATE') AND NOT has_database_privilege(current_database(),'CREATE')
        AND has_function_privilege('relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text)','EXECUTE')
        AND has_function_privilege('relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet)','EXECUTE')
        AND has_function_privilege('relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet,inet)','EXECUTE')
        AND has_function_privilege('relay_hosted.text_stream_check(text,uuid,uuid,uuid,text)','EXECUTE')
        AND has_function_privilege('relay_hosted.begin_proxy_io(text,uuid,uuid,uuid,bytea,inet,integer,integer)','EXECUTE')
        AND has_function_privilege('relay_hosted.finish_proxy_io(uuid)','EXECUTE')
        AND (NOT $1 OR (has_function_privilege('relay_hosted.take_web_catalog_refresh(text,uuid[])','EXECUTE')
        AND has_function_privilege('relay_hosted.finish_web_catalog_refresh(text,uuid,text[])','EXECUTE')
        AND has_function_privilege('relay_hosted.finish_web_catalog_refresh(text,uuid,text[],jsonb,jsonb)','EXECUTE')
        AND has_function_privilege('relay_hosted.take_source_probe(text)','EXECUTE')
        AND has_function_privilege('relay_hosted.claim_source_probe(text,uuid,integer,integer)','EXECUTE')
        AND has_function_privilege('relay_hosted.finish_source_probe(text,uuid,boolean,bigint,bigint,bigint,bigint,jsonb)','EXECUTE')))
        AND NOT EXISTS(SELECT FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace AND has_function_privilege(oid,'EXECUTE')
        AND proname NOT IN ('record_text_check','text_check_step','text_check_scope','text_stream_check',
        'take_web_catalog_refresh','finish_web_catalog_refresh','take_source_probe','claim_source_probe','finish_source_probe',
        'begin_proxy_io','finish_proxy_io'))
        AND NOT EXISTS(SELECT FROM pg_class WHERE relnamespace='relay_hosted'::regnamespace AND relkind IN ('r','v','p')
        AND (has_table_privilege(oid,'DELETE,TRUNCATE,TRIGGER') OR has_any_column_privilege(oid,'INSERT,UPDATE,REFERENCES')
        OR (relname NOT IN ('closed_installation','_sqlx_migrations') AND has_any_column_privilege(oid,'SELECT'))))")
        .bind(catalog).fetch_one(pool).await.map_err(|_|"cannot verify qualification role")?;
    if !permitted {
        return Err("a separate restricted qualification role is required");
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
    let outbound_policy = outbound_policy.clone().for_origin(scope.origin)?;
    // Keep the two large probe futures out of the caller's state machine.
    match read_profile(
        file,
        8192,
        "cannot read qualification profile",
        "invalid qualification profile",
    )? {
        CheckProfile::Stream(profile) => {
            Box::pin(stream::check(scope, vault, profile, &outbound_policy)).await
        }
        CheckProfile::Json(profile) => {
            Box::pin(check_json(scope, vault, *profile, &outbound_policy)).await
        }
    }
}

pub async fn check_watch(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    if crate::config::parse_origin(origin)?.0.scheme() != "https" {
        return Err("source catalog refresh requires HTTPS");
    }
    check_role(pool, origin, true).await
}

pub async fn watch(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    outbound_policy: &OutboundPolicy,
    refresh_sources: &[Uuid],
) -> Result<(), &'static str> {
    watch_with_balances(pool, origin, vault, outbound_policy, refresh_sources, false).await
}

pub async fn watch_with_balances(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    outbound_policy: &OutboundPolicy,
    refresh_sources: &[Uuid],
    balances: bool,
) -> Result<(), &'static str> {
    let outbound_policy = outbound_policy.clone().for_origin(origin)?;
    check_watch(pool, origin).await?;
    loop {
        catalog::refresh_one(
            pool,
            origin,
            vault,
            &outbound_policy,
            refresh_sources,
            balances,
        )
        .await?;
        health::check_one(pool, origin, vault, &outbound_policy).await?;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn check_json(
    scope: Scope<'_>,
    vault: &Vault,
    spec: Profile,
    outbound_policy: &OutboundPolicy,
) -> Result<(), &'static str> {
    let Scope {
        pool,
        origin,
        id: approved,
    } = scope;
    let p = &spec;
    let revisions =
        SourceRevisions::from_profile(p.provider_revision, p.proxy_revision, p.uses_proxy)
            .ok_or("invalid qualification profile")?;
    if p.scope != approved
        || [p.id, p.source].iter().any(Uuid::is_nil)
        || !is_hosted_model_id(&p.model)
        || p.source_label.trim() != p.source_label
        || p.source_label.is_empty()
        || p.source_label.len() > 96
        || p.source_label.chars().any(char::is_control)
        || !valid_bounds(
            p.max_input_bytes,
            p.max_output_tokens,
            p.tokens_per_byte,
            p.overhead_tokens,
        )
        || !(65..=3600).contains(&p.close_after_s)
        || !(60..=86400).contains(&p.valid_for_s)
        || p.conversion.as_ref().is_some_and(|c| {
            p.uses_proxy || !p.message_features.is_empty() || !c.valid(&p.endpoint)
        })
        || p.interaction.as_ref().is_some_and(|i| {
            p.uses_proxy
                || p.conversion.is_some()
                || !p.message_features.is_empty()
                || !i.valid(&p.endpoint)
        })
    {
        return Err("invalid qualification profile");
    }
    let route = SourceRoute::for_check(outbound_policy, p.source, &p.endpoint, revisions)?;
    let direct_ipv4 = route.outbound().direct_ipv4();
    let authority = Authorization {
        pool,
        origin,
        profile: p,
        direct_ipv4,
        proxy_ipv4: route.outbound().proxy_ipv4(),
    };
    let probe = TextProbe::new(
        route.outbound(),
        p.scope,
        p.id,
        &p.model,
        p.max_input_bytes as usize,
        p.max_output_tokens,
        Mode::Json(p),
    )?;
    match authority.step("prepare").await?.as_str() {
        "done" => return Ok(()),
        "prepared" => (),
        _ => return Err("check unavailable or previous send unconfirmed"),
    }
    let (source, client) = route
        .load_for_send(vault, Some(&p.model), Some((p.id, probe.request().body())))
        .await?;
    let _proxy = client.auxiliary(pool, origin, None, None).await?;
    let engine = client
        .runtime_for(source.clone(), probe.attempt.wire_api)
        .map_err(|_| "invalid qualification route")?;
    let reply = engine
        .execute(
            &probe.attempt,
            probe.request(),
            &CatalogClaim {
                authority: &authority,
                source: &source,
                client: &client,
            },
        )
        .await
        .map_err(|_| "model check not confirmed")?;
    if !probe.completed_with_usage(
        reply.kind,
        reply.usage,
        p.tokens_per_byte,
        p.overhead_tokens,
    ) || !probe::confirmed(
        probe.attempt.wire_api,
        p.conversion
            .as_ref()
            .map(|c| &c.features)
            .or_else(|| p.interaction.as_ref().map(|i| &i.features))
            .unwrap_or(&p.message_features),
        &reply.body,
    ) {
        return Err("model check outside approved profile");
    }
    let ok:bool=sqlx::query_scalar("SELECT relay_hosted.record_text_check($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17::text::inet,$18::text::inet)")
        .bind(origin).bind(p.scope).bind(p.id).bind(p.source).bind(p.provider_revision).bind(p.proxy_revision).bind(p.uses_proxy)
        .bind(&p.endpoint).bind(&p.model).bind(&p.source_label).bind(p.max_input_bytes).bind(p.max_output_tokens)
        .bind(p.tokens_per_byte).bind(p.overhead_tokens).bind(p.close_after_s).bind(p.valid_for_s)
        .bind(direct_ipv4.map(|ip| ip.to_string())).bind(authority.proxy_ipv4.map(|ip| ip.to_string()))
        .fetch_one(pool).await.map_err(|_|"cannot record route evidence")?;
    if ok {
        Ok(())
    } else {
        Err("scope, source state or credential changed during check")
    }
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
