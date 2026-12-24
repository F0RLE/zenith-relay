use super::{Scope, probe::TextProbe};
use crate::{db, inference::SourceBinding, outbound::OutboundPolicy, vault::Vault};
use serde::Deserialize;
use serde_json::Value;
use std::{future::Future, pin::Pin, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::{
    ClaimError, HostedAttempt, HostedDispatchAuthority, HostedStreamObservation,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) id: Uuid,
    pub(super) scope: Uuid,
    pub(super) stream_inventory: Uuid,
}

#[derive(Deserialize)]
struct Binding {
    #[serde(flatten)]
    supplier: SourceBinding,
    model: String,
    max_input_bytes: usize,
    max_output_tokens: i32,
    tokens_per_byte: i32,
    overhead_tokens: i32,
}

struct Check<'a> {
    scope: Scope<'a>,
    profile: Profile,
    message_profile: bool,
}

impl Check<'_> {
    async fn step(&self, phase: &str) -> Result<Value, &'static str> {
        let phase = match (self.message_profile, phase) {
            (true, "claim") => "claim_messages",
            (true, "record") => "record_messages",
            _ => phase,
        };
        let query = sqlx::query_scalar("SELECT relay_hosted.text_stream_check($1,$2,$3,$4,$5)")
            .bind(self.scope.origin)
            .bind(self.scope.id)
            .bind(self.profile.id)
            .bind(self.profile.stream_inventory)
            .bind(phase);
        let value: Option<Value> = query
            .fetch_one(self.scope.pool)
            .await
            .map_err(|_| "stream qualification store unavailable")?;
        value.ok_or("stream check unavailable for this inventory")
    }
}

impl HostedDispatchAuthority for Check<'_> {
    fn claim<'a>(
        &'a self,
        attempt: &'a HostedAttempt,
    ) -> Pin<Box<dyn Future<Output = Result<(), ClaimError>> + Send + 'a>> {
        Box::pin(async move {
            if attempt.attempt_id != self.profile.id.to_string() {
                return Err(ClaimError::Denied);
            }
            db::closed_setup(self.scope.pool, self.scope.origin)
                .await
                .map_err(|_| ClaimError::Unconfirmed)?;
            let result = self
                .step("claim")
                .await
                .map_err(|_| ClaimError::Unconfirmed)?;
            match result["state"].as_str() {
                Some("claimed") => Ok(()),
                Some("busy") => Err(ClaimError::Busy),
                _ => Err(ClaimError::Denied),
            }
        })
    }
}

pub(super) async fn check(
    scope: Scope<'_>,
    vault: &Vault,
    profile: Profile,
    policy: &OutboundPolicy,
) -> Result<(), &'static str> {
    if scope.id != profile.scope || profile.id.is_nil() || profile.stream_inventory.is_nil() {
        return Err("invalid stream qualification profile");
    }
    let mut check = Check {
        scope,
        profile,
        message_profile: false,
    };
    let prepared = check.step("prepare").await?;
    match prepared["state"].as_str() {
        Some("done") => return Ok(()),
        Some("prepared") => (),
        _ => return Err("stream check unavailable or previous send unconfirmed"),
    }
    let b: Binding =
        serde_json::from_value(prepared).map_err(|_| "invalid stream route binding")?;
    check.message_profile = !b.supplier.message_features.is_empty();
    let route = b.supplier.verified(policy)?;
    let probe = TextProbe::new(
        route.outbound(),
        check.scope.id,
        check.profile.id,
        &b.model,
        b.max_input_bytes,
        b.max_output_tokens,
        super::probe::Mode::Stream(&b.supplier),
    )?;
    let (source, client) = route
        .load_for_send(
            vault,
            Some(&b.model),
            Some((check.profile.id, probe.request().body())),
        )
        .await?;
    let _proxy = client
        .auxiliary(
            check.scope.pool,
            check.scope.origin,
            Some(check.profile.stream_inventory),
            None,
        )
        .await?;
    let runtime = client
        .runtime_for(source, probe.attempt.wire_api)
        .map_err(|_| "invalid stream route")?;
    let mut stream = runtime
        .start_stream(
            &probe.attempt,
            probe.request(),
            &check,
            Instant::now() + Duration::from_secs(30),
        )
        .await
        .map_err(|_| "stream model check not confirmed")?;
    if check.message_profile {
        stream
            .collect_message_probe()
            .map_err(|_| "invalid native Messages stream binding")?;
    }
    while let Some(frame) = stream
        .next_frame()
        .await
        .map_err(|_| "stream model check not confirmed")?
    {
        if let HostedStreamObservation::Terminal {
            kind,
            usage,
            text_delta,
            ..
        } = frame.observation
        {
            let observed = match (&b.supplier.conversion, &b.supplier.interaction) {
                (Some(c), None) => stream.converted_response().is_some_and(|body| {
                    (text_delta || !c.features.is_empty())
                        && super::probe::confirmed(c.client_wire, &c.features, body)
                }),
                (None, Some(i)) => {
                    let terminal = if i.store {
                        stream.stored_interaction_response()
                    } else {
                        stream.converted_response()
                    };
                    terminal.is_some_and(|body| {
                        (text_delta || !i.features.is_empty())
                            && super::probe::confirmed(probe.attempt.wire_api, &i.features, body)
                    })
                }
                (None, None) if check.message_profile => {
                    stream.message_probe_response().is_some_and(|body| {
                        super::probe::confirmed(
                            probe.attempt.wire_api,
                            &b.supplier.message_features,
                            body,
                        )
                    })
                }
                (None, None) => text_delta,
                _ => false,
            };
            if observed
                && probe.completed_with_usage(kind, usage, b.tokens_per_byte, b.overhead_tokens)
                && check.step("record").await?["state"] == "done"
            {
                return Ok(());
            }
            break;
        }
    }
    Err("stream model check did not yield the requested output and verified final usage")
}
