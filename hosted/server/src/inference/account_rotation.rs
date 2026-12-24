//! Anonymous scheduling hints from the local control process. These are only
//! used inside a verified set of included-capacity candidates, never as grants.
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zenith_relay_core::{
    CandidateQuotaReference,
    quota::{
        AccountQuotaEvidence, AccountQuotaLimits, LinkedAccountQuotaEvidence, QuotaSpendDeadline,
    },
    scheduler::rotation::{QuotaState, RotationCandidate, RotationEngine, RotationMode},
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Reading {
    pub remaining: u64,
    pub observed_ms: u64,
    pub reader: Option<Uuid>,
    pub valid_until_ms: Option<u64>,
    #[serde(default)]
    pub block_when_exhausted: bool,
    pub expected_reset_at_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct CreditReading {
    pub remaining: Option<u64>,
    pub unlimited: bool,
    pub observed_ms: Option<u64>,
    pub reset_at_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WindowReader {
    pub reader: Uuid,
    pub windows: AccountQuotaEvidence,
    pub excel_bps: bool,
    pub expires_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Policy {
    pub mode: RotationMode,
    pub priority: i32,
    pub weight: u32,
    pub slots: u32,
    /// The shared claim, not a worker-local engine, charges the owner's minute.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rpm: u32,
    #[serde(default)]
    pub affinity_work: u32,
    pub quota: Option<Reading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<CreditReading>,
    pub windows: AccountQuotaEvidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_budget: Option<zenith_relay_core::quota::ProviderBudget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readers: Vec<WindowReader>,
    pub limits: AccountQuotaLimits,
    pub deadline: Option<QuotaSpendDeadline>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Deserialize)]
pub(super) struct Account {
    pub physical: Uuid,
    #[serde(default)]
    pub occupied: u32,
    #[serde(flatten)]
    pub policy: Policy,
}

impl Account {
    pub fn install(
        &self,
        engine: &mut RotationEngine,
        id: &str,
        model: &str,
    ) -> Result<(), &'static str> {
        let policy = &self.policy;
        if policy
            .provider_budget
            .as_ref()
            .is_some_and(|budget| !budget.valid())
        {
            return Err("invalid provider quota evidence");
        }
        let mut buf = Uuid::encode_buffer();
        let key: &str = self.physical.as_hyphenated().encode_lower(&mut buf);
        if !engine.candidate(id).is_some_and(|c| {
            c.capacity_key == key
                && c.capacity_limit == policy.slots
                && c.priority == policy.priority
                && c.weight == policy.weight
                && c.routes.contains_key(model)
                && policy.provider_budget.as_ref().is_none_or(|budget| {
                    c.provider_budget.reserve_basis_points == budget.reserve_basis_points
                        && c.provider_budget.quota.observed_at_ms >= budget.quota.observed_at_ms
                })
        }) {
            // An order/weight/slot edit must not inject a blank quota sample.
            let mut candidate = engine
                .candidate(id)
                .filter(|c| c.capacity_key == key && c.routes.contains_key(model))
                .cloned()
                .unwrap_or_else(|| RotationCandidate::new(id, model, model))
                .with_capacity(key, policy.slots);
            candidate.priority = policy.priority;
            candidate.weight = policy.weight;
            if let Some(budget) = &policy.provider_budget {
                candidate.provider_budget.clone_from(budget);
            }
            engine.upsert(candidate)?;
            engine.sync_physical_limit(key, policy.slots);
        }
        let reading = policy.quota.as_ref();
        if reading.is_some_and(|q| q.remaining > 10_000 || policy.credits.is_some()) {
            return Err("invalid account scheduling evidence");
        }
        // The opaque IDs have no ordering relation to the original reader
        // IDs. Use the controller's order for ties, never a hash comparison.
        let reader_key = |reader: Uuid| {
            let rank = policy.readers.iter().position(|r| r.reader == reader);
            match rank {
                Some(rank) if policy.readers.len() > 1 => format!("{rank:08x}:{reader}"),
                _ => reader.to_string(),
            }
        };
        let linked = reading.and_then(|q| {
            Some(CandidateQuotaReference {
                source_account_id: reader_key(q.reader?),
                remaining_basis_points: q.remaining,
                observed_at_ms: q.observed_ms,
                valid_until_ms: q.valid_until_ms,
                block_when_exhausted: q.block_when_exhausted,
                expected_reset_at_ms: q.expected_reset_at_ms,
            })
        });
        if policy.readers.is_empty() {
            // Earlier heartbeats carried only the ranking reader's windows.
            engine.sync_account_windows(id, policy.limits, policy.windows, linked, policy.deadline);
        } else {
            let readers = policy
                .readers
                .iter()
                .map(|r| LinkedAccountQuotaEvidence {
                    source_account_id: reader_key(r.reader),
                    windows: r.windows.with_source_expiry(r.expires_at_ms),
                    authoritative: r.excel_bps,
                })
                .collect();
            engine.sync_account_evidence(
                id,
                policy.limits,
                policy.windows,
                linked,
                readers,
                policy.deadline,
            );
        }
        let installed = engine.candidate(id).ok_or("account route not installed")?;
        // Quotes are scheduling evidence, not newer provider observations.
        if !matches!(
            installed.quota,
            QuotaState::Unknown | QuotaState::Available | QuotaState::CreditFallback { .. }
        ) {
            return Ok(());
        }
        let direct = reading.filter(|q| q.reader.is_none());
        let quota = if let Some(credits) = &policy.credits {
            QuotaState::CreditFallback {
                reset_at_ms: credits.reset_at_ms,
            }
        } else if direct.is_some() {
            QuotaState::Available
        } else {
            QuotaState::Unknown
        };
        if installed.quota != quota {
            engine.set_quota(id, quota);
        }
        if let Some(q) = direct {
            engine.set_quota_remaining(id, Some(q.remaining), Some(q.observed_ms));
        }
        if let Some(credits) = &policy.credits {
            engine.set_provider_credits(
                id,
                credits.remaining,
                credits.unlimited,
                credits.observed_ms,
            );
        } else {
            engine.set_provider_credits(id, None, false, None);
        }
        Ok(())
    }
}
