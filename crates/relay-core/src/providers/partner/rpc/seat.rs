//! Devin seat management is a unary protobuf RPC, not a chat stream. Only
//! project the counters for the principal that authorized this exact slot.
use super::proto::{Field, fields};
use super::{BAD_WIRE, Client, Provider, RequestBuilder, Result, devin, header, parts};
use crate::ProviderSource;
use crate::providers::connectors::{AccountConnector, GrantCapacity};
use crate::quota::{
    ProviderQuotaUnit, ProviderWindow, QuotaFunding, QuotaOrigin, WindowAttribution,
};
use crate::sources::{SourcePlan, SourcePlanTier};

#[cfg(test)]
mod tests;

pub(crate) const ROOT: &str = "https://server.codeium.com";
const PATH: &str = "/exa.seat_management_pb.SeatManagementService/GetUserStatus";

pub(crate) struct Seat(GrantCapacity);

impl Seat {
    pub(crate) fn request(
        client: &Client,
        source: &ProviderSource,
    ) -> Option<(Self, RequestBuilder)> {
        let (Provider::Devin, Some(tag), session) = parts(&source.api_key)? else {
            return None;
        };
        let mut capacity = [0; 32];
        hex::decode_to_slice(tag, &mut capacity).ok()?;
        let (name, value) =
            crate::source_api_key_header_for(&source.base_url, source.wire_api, &source.api_key)
                .ok()?;
        let request = client
            .post(format!("{ROOT}{PATH}"))
            .header(name, value)
            .header(header::CONTENT_TYPE, "application/proto")
            .header(header::ACCEPT, "*/*")
            .header(header::USER_AGENT, "")
            .header("connect-protocol-version", "1")
            .body(devin::metadata(session, &source.id));
        Some((Self(GrantCapacity::from_sealed(capacity)), request))
    }

    pub(crate) fn read(
        &self,
        bytes: &[u8],
        now: u64,
    ) -> Result<(Vec<ProviderWindow>, Option<SourcePlan>)> {
        let reply = fields(bytes)?;
        let user = fields(one(&reply, 1)?.ok_or(BAD_WIRE)?.bytes()?)?;
        let subject = one(&user, 36)?.ok_or(BAD_WIRE)?.text()?;
        let status = fields(one(&user, 13)?.ok_or(BAD_WIRE)?.bytes()?)?;
        let info = nested(&status, 1)?;
        let org = nested(&info, 33)?;
        let mut identity = vec![subject];
        if let Some(id) = one(&org, 4)? {
            identity.push(id.text()?);
        }
        if !identity.iter().all(|id| super::super::valid(id, 255))
            || GrantCapacity::derive(Provider::Devin.connector_id(), &identity) != self.0
        {
            return Err(BAD_WIRE);
        }
        // Only a known plan name is publishable. Do not copy provider labels,
        // names, organization IDs or other profile fields into the snapshot.
        let tier = match one(&info, 2)?.map(Field::text).transpose()? {
            None | Some("") => None,
            Some("Pro") => Some(SourcePlanTier::Pro),
            Some(_) => Some(SourcePlanTier::Other),
        };
        let plan = SourcePlan {
            tier,
            starts_at_ms: timestamp(&status, 2)?,
            ends_at_ms: timestamp(&status, 3)?,
        };
        if let (Some(start), Some(end)) = (plan.starts_at_ms, plan.ends_at_ms)
            && start >= end
        {
            return Err(BAD_WIRE);
        }
        let plan = (plan != SourcePlan::default()).then_some(plan);
        let mut windows = Vec::with_capacity(2);
        for (counter, reset, name, seconds) in
            [(14, 17, "daily", 86_400), (15, 18, "weekly", 604_800)]
        {
            let reset_at_ms = one(&status, reset)?.map(millis).transpose()?;
            let Some(value) = one(&status, counter)? else {
                // A reset alone is not a counter, including protobuf defaults.
                continue;
            };
            let percent = value.number()?;
            if percent > 100
                || reset_at_ms.is_some_and(|at| {
                    at <= now || at > now.saturating_add((seconds + 3_600) * 1_000)
                })
            {
                return Err(BAD_WIRE);
            }
            windows.push(ProviderWindow {
                model: None,
                period_seconds: Some(seconds),
                unit: ProviderQuotaUnit::BasisPoints,
                limit: 10_000,
                remaining: percent * 100,
                reset_at_ms,
                attribution: WindowAttribution {
                    origin: Some(QuotaOrigin::ProviderCounter),
                    funding: Some(QuotaFunding::Included),
                    bucket: Some(name.into()),
                    // A rounded zero is a guard, not confirmed exhaustion.
                    ..Default::default()
                },
                retained_at_ms: None,
            });
        }
        if windows.is_empty() && plan.is_none() {
            return Err(BAD_WIRE);
        }
        Ok((windows, plan))
    }
}

fn one<'a, 'b>(row: &'b [(u32, Field<'a>)], tag: u32) -> Result<Option<&'b Field<'a>>> {
    let mut found = row.iter().filter(|(id, _)| *id == tag);
    let first = found.next().map(|(_, value)| value);
    if found.next().is_some() {
        return Err(BAD_WIRE);
    }
    Ok(first)
}

fn nested<'a>(row: &[(u32, Field<'a>)], tag: u32) -> Result<Vec<(u32, Field<'a>)>> {
    match one(row, tag)? {
        Some(value) => fields(value.bytes()?),
        None => Ok(Vec::new()),
    }
}

fn millis(field: &Field<'_>) -> Result<u64> {
    let seconds = field.number()?;
    if !(1..=253_402_300_799).contains(&seconds) {
        return Err(BAD_WIRE);
    }
    Ok(seconds * 1_000)
}

fn timestamp(row: &[(u32, Field<'_>)], tag: u32) -> Result<Option<u64>> {
    let Some(value) = one(row, tag)? else {
        return Ok(None);
    };
    let date = fields(value.bytes()?)?;
    let ms = millis(one(&date, 1)?.ok_or(BAD_WIRE)?)?;
    let nanos = one(&date, 2)?.map(Field::number).transpose()?.unwrap_or(0);
    if nanos >= 1_000_000_000 {
        return Err(BAD_WIRE);
    }
    Ok(Some(ms + nanos / 1_000_000))
}
