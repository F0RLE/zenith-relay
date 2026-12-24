//! Personal Copilot SDK v4 reads. No implicit CLI account, session, agent
//! tools, direct model API or billable prompts.
use super::{Binding, Connection, MISMATCH, RECONNECT, SecretBackend, timestamp};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use zeroize::Zeroizing;

mod rpc;
#[cfg(test)]
mod tests;

const UNAVAILABLE: &str = "Copilot inventory unavailable";
const PROTOCOL: &str = "unsupported Copilot runtime response";

/// An unavailable read is distinct from an empty catalog or zero allowance.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub observed_at_ms: u64,
    pub models: Option<Vec<Model>>,
    pub quotas: Option<Quotas>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    id: String,
    name: String,
    capabilities: Capabilities,
    policy: Option<Policy>,
    #[serde(default, deserialize_with = "observation")]
    billing: Option<Billing>,
    #[serde(default)]
    supported_reasoning_efforts: Vec<String>,
    #[serde(default)]
    supported_service_tiers: Vec<String>,
    #[serde(default, skip_serializing)]
    utility: bool,
    #[serde(default, skip_serializing)]
    custom_model: Option<serde::de::IgnoredAny>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Policy {
    state: PolicyState,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum PolicyState {
    Enabled,
    Disabled,
    Unconfigured,
}

#[derive(Clone, Deserialize, Serialize)]
struct Capabilities {
    supports: Option<Supports>,
    limits: Option<Limits>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Supports {
    thinking: Option<bool>,
    vision: Option<bool>,
    tool_calls: Option<bool>,
    reasoning_effort: Option<bool>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct Limits {
    max_prompt_tokens: Option<u32>,
    max_output_tokens: Option<u32>,
    max_context_window_tokens: Option<u32>,
}

// A malformed optional provider reading must not erase the rest of the
// catalog or other independent entitlements in the same response.
fn observation<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = Box::<serde_json::value::RawValue>::deserialize(d)?;
    Ok(serde_json::from_str(raw.get()).ok())
}

/// Copilot AI credits per original billing batch, never a USD tariff.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Billing {
    multiplier: Option<f64>,
    discount_percent: Option<u8>,
    token_prices: Option<Prices>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Prices {
    batch_size: u32,
    #[serde(flatten)]
    standard: Rates,
    long_context: Option<Rates>,
}

// Deserialize each view from JSON directly. Buffering decimal values through
// serde(flatten) loses their numeric representation with arbitrary_precision.
impl<'de> Deserialize<'de> for Prices {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope {
            batch_size: u32,
            long_context: Option<Rates>,
        }
        let raw = Box::<serde_json::value::RawValue>::deserialize(d)?;
        let header: Envelope = serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?;
        Ok(Self {
            batch_size: header.batch_size,
            standard: serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?,
            long_context: header.long_context,
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Rates {
    max_prompt_tokens: Option<u32>,
    input_price: Option<f64>,
    output_price: Option<f64>,
    cache_read_price: Option<f64>,
    cache_write_price: Option<f64>,
    cache_write1h_price: Option<f64>,
}

impl Rates {
    fn valid(&self) -> bool {
        self.max_prompt_tokens != Some(0)
            && [
                self.input_price,
                self.output_price,
                self.cache_read_price,
                self.cache_write_price,
                self.cache_write1h_price,
            ]
            .into_iter()
            .flatten()
            .all(|v| v.is_finite() && v >= 0.0)
    }
}

impl Billing {
    fn valid(&self) -> bool {
        self.multiplier.is_none_or(|m| m.is_finite() && m >= 0.0)
            && self.discount_percent.is_none_or(|d| d <= 100)
            && self.token_prices.as_ref().is_none_or(|p| {
                p.batch_size > 0
                    && p.standard.valid()
                    && p.long_context.as_ref().is_none_or(Rates::valid)
            })
    }
}

#[derive(Deserialize)]
struct Catalog {
    models: Vec<Model>,
}

impl Catalog {
    fn public(mut self, token: &str) -> Option<Vec<Model>> {
        if self.models.len() > crate::MAX_MODEL_LIST_LEN {
            return None;
        }
        self.models
            .retain(|model| !model.utility && model.custom_model.is_none());
        let mut seen = HashSet::new();
        for model in &mut self.models {
            if model.billing.as_ref().is_some_and(|b| !b.valid()) {
                model.billing = None;
            }
            if !crate::is_hosted_model_id(&model.id)
                || !seen.insert(&model.id)
                || !crate::is_valid_model_id(&model.name)
                || model.name.trim() != model.name
                || [
                    &model.supported_reasoning_efforts,
                    &model.supported_service_tiers,
                ]
                .iter()
                .any(|items| {
                    items.len() > 16 || !items.iter().all(|s| crate::is_ascii_token(s, 32))
                })
                || [&model.id, &model.name]
                    .into_iter()
                    .chain(&model.supported_reasoning_efforts)
                    .chain(&model.supported_service_tiers)
                    .any(|s| {
                        [token, "gho_", "ghr_", "ghu_"]
                            .iter()
                            .any(|key| s.contains(key))
                    })
            {
                return None;
            }
        }
        Some(self.models)
    }
}

// Separate entitlements, not necessarily quotas of any particular model.
// Never sum them or authorize a paid transition from a percentage.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Quotas {
    #[serde(default, deserialize_with = "observation")]
    chat: Option<Snapshot>,
    #[serde(default, deserialize_with = "observation")]
    completions: Option<Snapshot>,
    #[serde(default, deserialize_with = "observation")]
    premium_interactions: Option<Snapshot>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    is_unlimited_entitlement: bool,
    entitlement_requests: i64,
    used_requests: f64,
    usage_allowed_with_exhausted_quota: bool,
    remaining_percentage: f64,
    overage: f64,
    overage_allowed_with_exhausted_quota: bool,
    reset_date: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Allowances {
    quota_snapshots: Quotas,
}

impl Allowances {
    fn public(self) -> Option<Quotas> {
        let mut q = self.quota_snapshots;
        let mut any = false;
        for slot in [&mut q.chat, &mut q.completions, &mut q.premium_interactions] {
            let Some(counter) = slot else { continue };
            if counter.is_unlimited_entitlement != (counter.entitlement_requests == -1)
                || counter.entitlement_requests < -1
                || counter.used_requests < 0.0
                || counter.overage < 0.0
                || !(0.0..=100.0).contains(&counter.remaining_percentage)
                || counter.reset_date.as_ref().is_some_and(|s| {
                    s.len() > 64
                        || (chrono::DateTime::parse_from_rfc3339(s).is_err()
                            && !(s.len() == 10
                                && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()))
                })
            {
                *slot = None;
            } else {
                any = true;
            }
        }
        any.then_some(q)
    }
}

/// Prepared under the host's credential lock, consumed once over private
/// stdio. The host must recheck the binding before publishing the observation.
pub struct Probe {
    access: Zeroizing<String>,
    expires: u64,
}

impl Connection {
    pub fn copilot_probe(
        store: &impl SecretBackend,
        app: &str,
        binding: &Binding,
    ) -> Result<Probe, &'static str> {
        let grant = Self::load(store, app)?.ok_or(RECONNECT)?;
        if grant.0.renewing || grant.0.tokens.expires <= timestamp()? {
            return Err(RECONNECT);
        }
        if grant.binding()? != *binding {
            return Err(MISMATCH);
        }
        Ok(Probe {
            access: Zeroizing::new(grant.0.tokens.access.clone()),
            expires: grant.0.tokens.expires,
        })
    }
}

impl Probe {
    pub async fn read(
        self,
        input: impl AsyncRead + Unpin,
        mut output: impl AsyncWrite + Unpin,
    ) -> Result<Inventory, &'static str> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Connected {
            ok: bool,
            protocol_version: u32,
        }
        let mut input = BufReader::new(input);
        let mut call = async |id, method: &'static str| {
            if timestamp()? >= self.expires {
                return Err(RECONNECT);
            }
            let token = (id != 1).then_some(self.access.as_str());
            rpc::send(&mut output, id, method, token).await?;
            rpc::receive(&mut input, id).await
        };
        let read = async {
            let hello = call(1, "connect").await?;
            if !matches!(
                hello.decode(),
                Some(Connected {
                    ok: true,
                    protocol_version: 4
                })
            ) {
                return Err(PROTOCOL);
            }
            let models = call(2, "models.list")
                .await?
                .decode::<Catalog>()
                .and_then(|v| v.public(&self.access));
            let quotas = call(3, "account.getQuota")
                .await?
                .decode::<Allowances>()
                .and_then(Allowances::public);
            if models.is_none() && quotas.is_none() {
                return Err(UNAVAILABLE);
            }
            let observed_at_ms = timestamp()?;
            if observed_at_ms >= self.expires {
                return Err(RECONNECT);
            }
            Ok(Inventory {
                models,
                quotas,
                observed_at_ms,
            })
        };
        tokio::time::timeout(Duration::from_secs(20), read)
            .await
            .map_err(|_| UNAVAILABLE)?
    }
}
