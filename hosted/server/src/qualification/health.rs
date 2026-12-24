use super::{Duration, Future, OutboundPolicy, PgPool, Pin, Uuid, Vault, probe::TextProbe};
use crate::inference::SourceBinding;
use serde::Deserialize;
use serde_json::Value;
use zenith_relay_core::gateway::hosted::{
    ClaimError, HostedAttempt, HostedDispatchAuthority, HostedExecutionError, HostedTerminalKind,
    hosted_has_text,
};

#[derive(Deserialize)]
struct Lease {
    lease: Uuid,
    scope: Uuid,
    model: String,
    max_input_bytes: usize,
    max_output_tokens: i32,
    #[serde(flatten)]
    binding: SourceBinding,
}

struct Claim<'a> {
    pool: &'a PgPool,
    origin: &'a str,
    lease: Uuid,
    bytes: i32,
    output: i32,
}

impl HostedDispatchAuthority for Claim<'_> {
    fn claim<'a>(
        &'a self,
        attempt: &'a HostedAttempt,
    ) -> Pin<Box<dyn Future<Output = Result<(), ClaimError>> + Send + 'a>> {
        Box::pin(async move {
            if attempt.attempt_id != self.lease.to_string() {
                return Err(ClaimError::Denied);
            }
            let claimed: bool =
                sqlx::query_scalar("SELECT relay_hosted.claim_source_probe($1,$2,$3,$4)")
                    .bind(self.origin)
                    .bind(self.lease)
                    .bind(self.bytes)
                    .bind(self.output)
                    .fetch_one(self.pool)
                    .await
                    .map_err(|_| ClaimError::Unconfirmed)?;
            if claimed {
                Ok(())
            } else {
                Err(ClaimError::Denied)
            }
        })
    }
}

#[derive(Default)]
struct Observation {
    healthy: bool,
    retry_s: i64,
    usage: [Option<i64>; 3],
    writes: Option<Value>,
}

async fn observe(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    policy: &OutboundPolicy,
    lease: &Lease,
) -> Option<Observation> {
    let route = lease.binding.verified(policy).ok()?;
    let probe = TextProbe::new(
        route.outbound(),
        lease.scope,
        lease.lease,
        &lease.model,
        lease.max_input_bytes,
        lease.max_output_tokens,
        super::probe::Mode::Health(lease.binding.conversion.as_ref()),
    )
    .ok()?;
    let (source, client) = route.load(vault, Some(&lease.model)).await.ok()?;
    let _proxy = client
        .auxiliary(pool, origin, None, Some(lease.lease))
        .await
        .ok()?;
    let engine = client.runtime_for(source, probe.attempt.wire_api).ok()?;
    Some(
        match engine
            .execute(
                &probe.attempt,
                probe.request(),
                &Claim {
                    pool,
                    origin,
                    lease: lease.lease,
                    bytes: probe.input_bytes.try_into().ok()?,
                    output: probe.attempt.max_output_tokens.try_into().ok()?,
                },
            )
            .await
        {
            Ok(reply) => {
                let valid = hosted_has_text(probe.attempt.wire_api, &reply.body);
                Observation {
                    healthy: valid
                        && matches!(
                            reply.kind,
                            HostedTerminalKind::Completed | HostedTerminalKind::Incomplete
                        ),
                    usage: reply.usage.billable(),
                    writes: reply.usage.cache_write_observation(),
                    ..Default::default()
                }
            }
            Err(
                HostedExecutionError::Cooldown(ms)
                | HostedExecutionError::ProviderLimit {
                    retry_ms: Some(ms), ..
                },
            ) => Observation {
                retry_s: ms.div_ceil(1_000).min(604_800) as i64,
                ..Default::default()
            },
            Err(_) => Observation::default(),
        },
    )
}

pub(super) async fn check_one(
    pool: &PgPool,
    origin: &str,
    vault: &Vault,
    policy: &OutboundPolicy,
) -> Result<(), &'static str> {
    let job: Option<sqlx::types::Json<Lease>> =
        sqlx::query_scalar("SELECT relay_hosted.take_source_probe($1)")
            .bind(origin)
            .fetch_one(pool)
            .await
            .map_err(|_| "probe queue unavailable")?;
    let Some(sqlx::types::Json(job)) = job else {
        return Ok(());
    };
    let result = tokio::time::timeout(
        Duration::from_secs(40),
        observe(pool, origin, vault, policy, &job),
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_default();
    let [input, cached, output] = result.usage;
    sqlx::query("SELECT relay_hosted.finish_source_probe($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(origin)
        .bind(job.lease)
        .bind(result.healthy)
        .bind(result.retry_s)
        .bind(input)
        .bind(cached)
        .bind(output)
        .bind(result.writes)
        .execute(pool)
        .await
        .map_err(|_| "probe result unavailable")?;
    Ok(())
}
