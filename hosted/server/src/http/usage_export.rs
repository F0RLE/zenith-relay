use super::{ReadBudget, ResponseResult, UsageScope, error};
use axum::{
    http::{StatusCode, header},
    response::IntoResponse,
};
use ring::hmac;
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, sync::Mutex};
use tokio::sync::SemaphorePermit;
use uuid::Uuid;

const MAX_ROWS: usize = 1024;
const MAX_BYTES: usize = 8 * 1024 * 1024;
static EXPORTS: Queue = Queue::new(2, 8);

pub(crate) enum Format {
    Csv,
    Json,
}

// One outstanding operation per verified workspace across both formats.
// The operator is a single separate principal, not a client-selected ID.
struct Queue {
    active: Mutex<BTreeSet<Option<UsageScope>>>,
    csv: ReadBudget,
    json: ReadBudget,
}

struct Claim<'a>(&'a Queue, Option<UsageScope>);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        zenith_relay_core::poison::mutex(&self.0.active).remove(&self.1);
    }
}

pub(crate) struct Permit<'a> {
    _slot: SemaphorePermit<'a>,
    _claim: Claim<'a>,
}

impl Queue {
    const fn new(running: usize, waiting: usize) -> Self {
        Self {
            active: Mutex::new(BTreeSet::new()),
            csv: ReadBudget::bounded(running, waiting),
            json: ReadBudget::bounded(running, waiting),
        }
    }

    async fn admit(&self, scope: Option<UsageScope>, format: Format) -> ResponseResult<Permit<'_>> {
        let busy = || {
            error(
                StatusCode::TOO_MANY_REQUESTS,
                "export_busy",
                "Too many downloads in progress.",
            )
        };
        if !zenith_relay_core::poison::mutex(&self.active).insert(scope) {
            return Err(busy().into());
        }
        let claim = Claim(self, scope);
        let queue = match format {
            Format::Csv => &self.csv,
            Format::Json => &self.json,
        };
        let slot = queue.wait().await.map_err(|_| busy())?;
        Ok(Permit {
            _slot: slot,
            _claim: claim,
        })
    }
}

pub(crate) async fn permit(
    scope: Option<UsageScope>,
    format: Format,
) -> ResponseResult<Permit<'static>> {
    EXPORTS.admit(scope, format).await
}

pub(crate) fn too_large() -> axum::response::Response {
    error(
        StatusCode::TOO_MANY_REQUESTS,
        "report_too_large",
        "Too many matching requests or too much diagnostic data. Narrow the filters.",
    )
}

pub(crate) fn response(payload: Value, owner: bool) -> ResponseResult {
    let rows = payload["items"]
        .as_array()
        .ok_or_else(crate::identity::unavailable)?;
    if rows.len() > MAX_ROWS {
        return Err(too_large().into());
    }
    let mut bytes = serde_json::to_vec(&archive(&payload, rows, owner, Uuid::new_v4()))
        .map_err(|_| crate::identity::unavailable())?;
    bytes.push(b'\n');
    if bytes.len() > MAX_BYTES {
        return Err(too_large().into());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"relay-usage.json\"",
            ),
        ],
        bytes,
    )
        .into_response())
}

struct References(hmac::Key);

impl References {
    fn get(&self, kind: &str, value: &Value) -> Option<String> {
        let id: Uuid = value.as_str()?.parse().ok()?;
        let mut context = hmac::Context::with_key(&self.0);
        context.update(kind.as_bytes());
        context.update(id.as_bytes());
        Some(format!(
            "ref_{}",
            hex::encode(&context.sign().as_ref()[..12])
        ))
    }
}

fn archive(payload: &Value, rows: &[Value], owner: bool, salt: Uuid) -> Value {
    let refs = References(hmac::Key::new(hmac::HMAC_SHA256, salt.as_bytes()));
    let filters = &payload["filters"];
    let mut selection = project(
        filters,
        &[
            "model",
            "bucket",
            "execution",
            "accounting",
            "protocol",
            "transport",
            "today",
            "issues",
            "stage",
            "origin",
            "category",
            "severity",
            "code",
        ],
    );
    for (field, kind) in [
        ("key_id", "key"),
        ("workspace", "workspace"),
        ("source_id", "source"),
    ] {
        if let Some(id) = refs.get(kind, &filters[field]) {
            selection.insert(format!("{kind}Ref"), json!(id));
        }
    }
    if filters["search"].is_string() {
        selection.insert("searchedRequestId".to_owned(), json!(true));
    }
    let requests = rows
        .iter()
        .map(|row| request(row, owner, &refs))
        .collect::<Vec<_>>();
    json!({
        "format": "relay-hosted-usage",
        "schemaVersion": 1,
        "scope": if owner { "owner" } else { "customer" },
        "fromMs": payload["from_ms"],
        "toMs": payload["to_ms"],
        "asOfMs": payload["as_of_ms"],
        "filters": selection,
        "semantics": {
            "references": "References correlate only within this file. Names, credentials and request or response content are excluded.",
            "range": "Request start time in UTC, from inclusive to exclusive. Diagnostic evidence can expire independently of usage.",
            "settlement": "USD in integer millionths. A hold is not a charge. Subtract posted credit from the original charge for the net charge.",
            "unknown": "Null or absent evidence is unknown or not applicable, not zero."
        },
        "requests": requests,
    })
}

fn request(row: &Value, owner: bool, refs: &References) -> Map<String, Value> {
    let receipt = &row["receipt"];
    let mut request = project(
        receipt,
        &[
            "model",
            "started_at_ms",
            "operation",
            "image_count",
            "execution",
            "accounting",
            "protocol",
            "transport",
            "elapsed_ms",
            "first_token_ms",
            "generation_tokens_per_second",
        ],
    );
    request.insert(
        "requestRef".into(),
        json!(refs.get("request", &receipt["request_id"])),
    );
    request.insert("keyRef".into(), json!(refs.get("key", &receipt["key_id"])));
    request.insert("usage".into(), json!(usage(receipt)));
    let mut settlement = project(
        receipt,
        &[
            "basis",
            "tariff_revision",
            "hold_micro_usd",
            "charge_micro_usd",
        ],
    );
    settlement.insert(
        "credit_micro_usd".into(),
        receipt["credit"]["amount_micro_usd"].clone(),
    );
    request.insert("settlement".into(), json!(settlement));
    if owner {
        add_owner_evidence(&mut request, row, refs);
    } else if let Some(diagnostic) = row.get("diagnostic").filter(|v| !v.is_null()) {
        request.insert(
            "diagnostic".into(),
            json!(project(
                diagnostic,
                &["coverage", "code", "summary", "next_action"]
            )),
        );
    }
    request
}

fn usage(receipt: &Value) -> Map<String, Value> {
    let mut usage = project(
        receipt,
        &[
            "input_tokens",
            "cached_tokens",
            "output_tokens",
            "total_tokens",
            "usage_quality",
        ],
    );
    let cache = &receipt["cache_write_usage"];
    if let Some(tokens) = cache["write_tokens"].as_str() {
        usage.insert("cache_write_tokens".into(), json!(tokens));
    }
    let by_ttl = project(&cache["by_ttl"], &["5m", "30m", "1h", "12h"]);
    if !by_ttl.is_empty() {
        usage.insert("cache_write_tokens_by_ttl".into(), json!(by_ttl));
    }
    if receipt["cache_storage"].is_object() {
        usage.insert(
            "cache_storage".into(),
            json!(project(
                &receipt["cache_storage"],
                &["action", "tokens", "storage_seconds"]
            )),
        );
    }
    usage
}

fn add_owner_evidence(request: &mut Map<String, Value>, row: &Value, refs: &References) {
    request.insert(
        "workspaceRef".into(),
        json!(refs.get("workspace", &row["workspace_id"])),
    );
    request.insert("streaming".into(), row["streaming"].clone());
    request.insert("issues".into(), row["issues"].clone());
    request.insert(
        "diagnosticCoverage".into(),
        row["diagnostic_coverage"].clone(),
    );
    let events = row["timeline"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| project(v, &["event", "at_ms"]))
        .collect::<Vec<_>>();
    request.insert("timeline".into(), json!(events));
    let attempt = &row["attempt"];
    if !attempt.is_null() {
        let mut view = project(
            attempt,
            &["purchase_revision", "terminal", "valued_micro_usd"],
        );
        if let Some(account) = row["claimed_account"].as_bool() {
            view.insert(
                "connectionType".into(),
                json!(if account { "account" } else { "api" }),
            );
            if account {
                let reason = if row["account_only"] == true {
                    "account_only"
                } else {
                    "account_route"
                };
                view.insert("selectionReason".into(), json!(reason));
                let evidence = match row["included_evidence"].as_str() {
                    Some("grant") => Some(("partner_oauth", None)),
                    Some("subscription_usage") => {
                        Some(("partner_oauth", Some("subscription_usage")))
                    }
                    Some("provider_counter") => Some(("partner_oauth", Some("provider_counter"))),
                    Some("subscription_key") => Some(("subscription_key", None)),
                    Some("key_subscription_usage") => {
                        Some(("subscription_key", Some("subscription_usage")))
                    }
                    Some("key_plan_remains") => Some(("subscription_key", Some("plan_remains"))),
                    _ => None,
                };
                if let Some((kind, origin)) = evidence {
                    view.insert("authorizationKind".into(), json!(kind));
                    if let Some(origin) = origin {
                        view.insert("quotaOrigin".into(), json!(origin));
                    }
                }
            } else if let Some(count) = attempt["backup"]["observations"]
                .as_array()
                .map(Vec::len)
                .filter(|n| (1..=128).contains(n))
                && attempt["backup"]["policy_revision"].is_string()
            {
                // An exhaustion proof is saved at claim. Never export observation
                // IDs, the policy payload, or an inferred current balance.
                view.insert("selectionReason".into(), json!("quota_fallback"));
                view.insert("quotaOrigin".into(), json!("subscription_observations"));
                view.insert("quotaObservations".into(), json!(count));
            } else if attempt["backup"].is_null() {
                view.insert("selectionReason".into(), json!("api_route"));
            }
        }
        view.insert(
            "attemptRef".into(),
            json!(refs.get("attempt", &attempt["id"])),
        );
        view.insert(
            "sourceRef".into(),
            json!(refs.get("source", &attempt["source_id"])),
        );
        request.insert("attempt".into(), json!(view));
    }
    let diagnostics = row["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| {
            let mut event = project(
                v,
                &[
                    "code",
                    "stage",
                    "origin",
                    "category",
                    "severity",
                    "cause_status",
                    "occurred_at_ms",
                    "observed_at_ms",
                ],
            );
            if let Some(status) = v["evidence"]["http_status"].as_u64() {
                event.insert("http_status".into(), json!(status));
            }
            event.insert(
                "attemptRef".into(),
                json!(refs.get("attempt", &v["attempt_id"])),
            );
            event
        })
        .collect::<Vec<_>>();
    request.insert("diagnostics".into(), json!(diagnostics));
}

fn project(value: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|key| value.get(key).map(|v| ((*key).to_owned(), v.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn export_queue_shares_claims_across_formats_and_releases_on_every_exit() {
        let queue = Queue::new(1, 2);
        let json = |n| queue.admit(Some([n; 32]), Format::Json);
        let csv = |n| queue.admit(Some([n; 32]), Format::Csv);
        let first = json(1).await.unwrap();
        assert!(csv(1).await.is_err());
        let mut second = Box::pin(json(2));
        let mut third = Box::pin(json(3));
        assert!(futures_util::poll!(&mut second).is_pending());
        assert!(futures_util::poll!(&mut third).is_pending());
        assert!(json(4).await.is_err());
        assert!(csv(2).await.is_err());
        drop(csv(4).await.unwrap());
        drop(first);
        assert!(futures_util::poll!(&mut third).is_pending());
        let running = second.await.unwrap();
        drop(third);
        drop(csv(3).await.unwrap());
        let mut expired = Box::pin(queue.admit(None, Format::Json));
        assert!(futures_util::poll!(&mut expired).is_pending());
        tokio::time::advance(std::time::Duration::from_secs(4)).await;
        assert!(expired.await.is_err());
        drop(running);
        drop(queue.admit(None, Format::Json).await.unwrap());
        assert!(queue.active.lock().unwrap().is_empty());
    }

    #[test]
    fn only_the_owner_gets_the_claimed_route_and_redacted_exhaustion_evidence() {
        let archive_attempt = |row: &Value| {
            archive(
                &Value::Null,
                std::slice::from_ref(row),
                true,
                Uuid::new_v4(),
            )["requests"][0]["attempt"]
                .clone()
        };
        let mut row = json!({"attempt": {"source_id": Uuid::new_v4()}});
        assert!(archive_attempt(&row).get("connectionType").is_none());
        row["claimed_account"] = json!(false);
        assert_eq!(archive_attempt(&row)["selectionReason"], "api_route");
        row["attempt"]["backup"] =
            json!({"policy_revision":"2","observations":["PRIVATE_A","PRIVATE_B"]});
        let backup = archive_attempt(&row);
        assert_eq!(backup["connectionType"], "api");
        assert_eq!(backup["selectionReason"], "quota_fallback");
        assert_eq!(backup["quotaObservations"], 2);
        assert_eq!(backup["quotaOrigin"], "subscription_observations");
        assert!(!backup.to_string().contains("PRIVATE"));
        let customer = archive(
            &Value::Null,
            std::slice::from_ref(&row),
            false,
            Uuid::new_v4(),
        );
        assert!(customer["requests"][0].get("attempt").is_none());
        row["attempt"]["backup"] = Value::Null;
        row["claimed_account"] = json!(true);
        row["account_only"] = json!(true);
        assert_eq!(archive_attempt(&row)["connectionType"], "account");
        assert_eq!(archive_attempt(&row)["selectionReason"], "account_only");
        row["included_evidence"] = json!("PRIVATE_NOT_A_KIND");
        assert!(!archive_attempt(&row).to_string().contains("PRIVATE"));
        row["included_evidence"] = json!("grant");
        let included = archive_attempt(&row);
        assert_eq!(included["authorizationKind"], "partner_oauth");
        assert!(included.get("quotaOrigin").is_none());
        row["included_evidence"] = json!("subscription_usage");
        assert_eq!(archive_attempt(&row)["quotaOrigin"], "subscription_usage");
        row["included_evidence"] = json!("provider_counter");
        assert_eq!(archive_attempt(&row)["quotaOrigin"], "provider_counter");
        for (code, origin) in [
            ("subscription_key", None),
            ("key_subscription_usage", Some("subscription_usage")),
            ("key_plan_remains", Some("plan_remains")),
        ] {
            row["included_evidence"] = json!(code);
            let included = archive_attempt(&row);
            assert_eq!(included["authorizationKind"], "subscription_key");
            assert_eq!(included.get("quotaOrigin").and_then(Value::as_str), origin);
        }
        row["included_evidence"] = json!("subscription_usage");
        let customer = archive(
            &Value::Null,
            std::slice::from_ref(&row),
            false,
            Uuid::new_v4(),
        );
        assert!(!customer.to_string().contains("subscription_usage"));
        assert!(!customer.to_string().contains("partner_oauth"));
        row["attempt"] = Value::Null;
        assert!(archive_attempt(&row).is_null());
    }

    #[test]
    fn archive_keeps_file_local_refs_and_drops_sensitive_fields() {
        let id = Uuid::new_v4();
        let request = Uuid::new_v4();
        let row = json!({
            "receipt": {"key_id":id,"request_id":request,"model":"fixture",
                "cache_write_usage":{"write_tokens":"12","by_ttl":{"30m":"9","12h":"3","unknown":"SECRET"},"raw_body":"SECRET"},
                "cache_storage":{"action":"create","tokens":"12","storage_seconds":"1800","name":"SECRET"},
                "credit":{"amount_micro_usd":"5","wallet_receipt_id":id},"input":"SECRET"},
            "key_name":"SECRET","workspace_id": id,"diagnostics": [{"attempt_id":id,"code":"fixture",
                "evidence":{"http_status":503,"raw_body":"SECRET"}}],
            "attempt":{"id":id,"source_id":id,"url":"SECRET"},"diagnostic":{"code":"fixture","provider":"SECRET"}
        });
        let payload = json!({"from_ms":1,"to_ms":2,"as_of_ms":2,
            "filters":{"search":"SECRET","key_id":id,"workspace":id,"source_id":id}});
        let owner = archive(&payload, &[row.clone(), row.clone()], true, Uuid::new_v4());
        let again = archive(&payload, std::slice::from_ref(&row), true, Uuid::new_v4());
        let a = &owner["requests"][0];
        let b = &owner["requests"][1];
        assert_eq!(a["keyRef"], b["keyRef"]);
        assert_eq!(a["keyRef"], owner["filters"]["keyRef"]);
        assert_eq!(a["attempt"]["sourceRef"], owner["filters"]["sourceRef"]);
        assert_eq!(
            a["attempt"]["attemptRef"],
            a["diagnostics"][0]["attemptRef"]
        );
        assert_ne!(a["requestRef"], again["requests"][0]["requestRef"]);
        assert_ne!(a["workspaceRef"], a["keyRef"]);
        assert!(a.get("semantics").is_none());
        assert_eq!(a["usage"]["cache_write_tokens"], "12");
        assert_eq!(
            a["usage"]["cache_write_tokens_by_ttl"],
            json!({"30m":"9","12h":"3"})
        );
        assert_eq!(a["usage"]["cache_storage"]["storage_seconds"], "1800");
        let customer = archive(&payload, &[row], false, Uuid::new_v4());
        let c = &customer["requests"][0];
        assert!(c.get("attempt").is_none() && c.get("diagnostics").is_none());
        for document in [owner, customer] {
            let text = document.to_string();
            assert!(
                !text.contains("SECRET")
                    && !text.contains(&id.to_string())
                    && !text.contains(&request.to_string())
            );
            assert_eq!(text.matches("\"semantics\"").count(), 1);
        }
    }
}
