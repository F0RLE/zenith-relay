use super::*;
use crate::providers::keys::{KeyAccess, KeyConnector, PlanMeter};
use crate::quota::{
    ProviderQuota, ProviderQuotaUnit, ProviderWindow, QuotaFunding, QuotaOrigin, QuotaPeriod,
    WindowAttribution,
};
use crate::{ProviderSource, SourceRead};
use serde_json::Value;

pub(super) fn plan_counter(provider: SourceStatsProvider) -> Option<QuotaOrigin> {
    match provider {
        SourceStatsProvider::KimiCode => KeyConnector::KimiCode.plan_counter(),
        SourceStatsProvider::MinimaxPlan => KeyConnector::MinimaxPlan.plan_counter(),
        SourceStatsProvider::Antigravity => {
            KeyConnector::Partner(crate::providers::partner::Provider::Antigravity).plan_counter()
        }
        SourceStatsProvider::GoogleUltra => {
            KeyConnector::Partner(crate::providers::partner::Provider::GoogleUltra).plan_counter()
        }
        SourceStatsProvider::Devin => {
            KeyConnector::Partner(crate::providers::partner::Provider::Devin).plan_counter()
        }
        _ => None,
    }
}

/// The stats origin is chosen by the registered plan, never by discovery,
/// response data or a redirect. An ordinary API key cannot opt in by URL.
pub async fn read_subscription_stats(
    access: KeyAccess,
    source: &ProviderSource,
    scope: ManagementHttpScope,
) -> SourceRead<Result<SourceProviderStats, String>> {
    let invalid = || SourceRead {
        read_value: Err("invalid subscription credential or endpoint".into()),
        retry_after_ms: None,
    };
    if access
        .validate_key(&source.base_url, &source.api_key)
        .is_err()
    {
        return invalid();
    }
    let Some(meter) = access.connector.plan_meter() else {
        if matches!(access.connector, KeyConnector::Partner(_)) {
            return SourceRead {
                read_value: Ok(SourceProviderStats::empty(
                    SourceStatsProvider::Unsupported,
                    SourceStatsStatus::Unsupported,
                )),
                retry_after_ms: None,
            };
        }
        return invalid();
    };
    let token = if matches!(access.connector, KeyConnector::Partner(_)) {
        let Some((_, token)) = crate::providers::partner::bearer(&source.api_key) else {
            return invalid();
        };
        token
    } else {
        &source.api_key
    };
    let client = match StatsClient::new_with_scope_and_proxy(
        meter.counter_base(&source.base_url),
        token,
        source.proxy_url.as_deref(),
        scope,
    ) {
        Ok(client) => client,
        Err(_) => return invalid(),
    };
    let stats = meter.read(&client, source).await;
    SourceRead {
        read_value: Ok(stats),
        retry_after_ms: client.hints.delay(),
    }
}

impl PlanMeter {
    pub(super) fn counter_base(self, root: &str) -> &str {
        match self {
            Self::KimiUsage => root,
            Self::MinimaxRemains => "https://api.minimax.io/backend/account",
            Self::AntigravityQuota => "https://cloudcode-pa.googleapis.com",
            Self::GoogleUltraQuota => "https://generativelanguage.googleapis.com",
            Self::DevinSeat => crate::providers::partner::rpc::seat::ROOT,
        }
    }

    pub(super) async fn read(
        self,
        client: &StatsClient,
        source: &ProviderSource,
    ) -> SourceProviderStats {
        let provider = match self {
            Self::KimiUsage => SourceStatsProvider::KimiCode,
            Self::MinimaxRemains => SourceStatsProvider::MinimaxPlan,
            Self::AntigravityQuota => SourceStatsProvider::Antigravity,
            Self::GoogleUltraQuota => SourceStatsProvider::GoogleUltra,
            Self::DevinSeat => SourceStatsProvider::Devin,
        };
        let result = match self {
            Self::DevinSeat => client.devin_seat(source).await,
            Self::AntigravityQuota => antigravity_windows(client, source).await.map(|w| (w, None)),
            Self::GoogleUltraQuota => google_ultra_windows(client, source)
                .await
                .map(|w| (w, None)),
            Self::KimiUsage | Self::MinimaxRemains => {
                let path = if self == Self::KimiUsage {
                    "usages"
                } else {
                    "token_plan/remains_percent"
                };
                let headers = crate::providers::partner::bearer(&source.api_key)
                    .map(|(provider, _)| {
                        crate::providers::partner::client::grant_headers(
                            provider,
                            &source.api_key,
                            &source.id,
                        )
                    })
                    .unwrap_or_default();
                client
                    .get_with_headers(path, false, true, headers)
                    .await
                    .and_then(|body| self.windows(&body, &source.models))
                    .map(|w| (w, None))
            }
        };
        match result {
            Ok((windows, plan)) => {
                let mut stats = SourceProviderStats::empty(provider, SourceStatsStatus::Available);
                stats.balance_kind = SourceBalanceKind::Subscription;
                stats.quota_windows = windows;
                stats.subscription_plan = plan;
                stats
            }
            Err(status) => SourceProviderStats::empty(provider, status),
        }
    }

    fn windows(
        self,
        body: &Value,
        models: &[String],
    ) -> Result<Vec<ProviderWindow>, SourceStatsStatus> {
        match self {
            Self::KimiUsage => kimi(body),
            Self::MinimaxRemains => {
                if matches!(
                    body.pointer("/base_resp/status_code").and_then(count),
                    Some(1016 | 1003)
                ) {
                    return Err(SourceStatsStatus::Unauthorized);
                }
                minimax(body, models)
            }
            Self::AntigravityQuota | Self::GoogleUltraQuota | Self::DevinSeat => None,
        }
        .filter(|w| {
            !w.is_empty()
                && w.len() <= ProviderQuota::MAX_WINDOWS
                && w.iter().all(ProviderWindow::valid)
        })
        .ok_or(SourceStatsStatus::InvalidResponse)
    }
}

fn antigravity_fraction_bp(value: &Value) -> Option<(u64, bool)> {
    let fraction = value.as_f64()?;
    if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
        return None;
    }
    let exhausted = fraction <= 0.0;
    let remaining = if fraction >= 1.0 {
        10_000
    } else if exhausted {
        0
    } else {
        ((fraction * 10_000.0).floor() as u64).clamp(1, 9_999)
    };
    Some((remaining, exhausted))
}

fn antigravity_window(
    model: Option<String>,
    period_seconds: Option<u64>,
    bucket: Option<&str>,
    fraction: &Value,
    reset: Option<&Value>,
) -> Option<ProviderWindow> {
    let (remaining, exhausted) = antigravity_fraction_bp(fraction)?;
    let period = match period_seconds {
        Some(18_000) => Some(QuotaPeriod::Rolling),
        Some(604_800) => Some(QuotaPeriod::Fixed),
        _ => None,
    };
    Some(ProviderWindow {
        model,
        period_seconds,
        unit: ProviderQuotaUnit::BasisPoints,
        limit: 10_000,
        remaining,
        reset_at_ms: reset.and_then(kimi_reset),
        attribution: WindowAttribution {
            origin: Some(QuotaOrigin::ProviderCounter),
            funding: Some(QuotaFunding::Included),
            period,
            bucket: bucket.map(str::to_owned),
            confirmed_exhaustion: exhausted,
            ..Default::default()
        },
        retained_at_ms: None,
    })
}

fn antigravity_models(body: &Value) -> Option<Vec<ProviderWindow>> {
    let models = body.get("models")?.as_object()?;
    let mut windows = Vec::new();
    for (id, info) in models {
        let Some(quota) = info.get("quotaInfo").filter(|quota| !quota.is_null()) else {
            continue;
        };
        if !quota.is_object() {
            return None;
        }
        let fraction = quota.get("remainingFraction")?;
        windows.push(antigravity_window(
            Some(id.clone()),
            None,
            None,
            fraction,
            quota.get("resetTime"),
        )?);
    }
    Some(windows)
}

fn antigravity_summary(body: &Value, models: &[String]) -> Option<Vec<ProviderWindow>> {
    let groups = body.get("groups")?.as_array()?;
    let mut windows = Vec::new();
    for group in groups {
        let name = group
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_claude = name.contains("claude") || name.contains("gpt");
        let buckets = group.get("buckets")?.as_array()?;
        for bucket in buckets {
            let window = bucket
                .get("window")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let bucket_id = bucket
                .get("bucketId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let display = bucket
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let text = format!("{window} {bucket_id} {display}");
            let is_weekly = text.contains("week") || text.contains("168") || text.contains("7d");
            let is_5h = !is_weekly
                && (text.contains("5h")
                    || text.contains("5 hour")
                    || text.contains("hour")
                    || text.contains("five")
                    || text.contains("18000"));
            if !is_weekly && !is_5h {
                continue;
            }
            let (period_seconds, bucket_name) = if is_weekly {
                (604_800, "weekly")
            } else {
                (18_000, "5h")
            };
            let fraction = bucket.get("remainingFraction")?;
            let reset = bucket.get("resetTime");
            for model in models {
                let lower = model.to_ascii_lowercase();
                let matches = if is_claude {
                    lower.starts_with("claude") || lower.starts_with("gpt")
                } else {
                    lower.starts_with("gemini")
                };
                if !matches {
                    continue;
                }
                windows.push(antigravity_window(
                    Some(model.clone()),
                    Some(period_seconds),
                    Some(bucket_name),
                    fraction,
                    reset,
                )?);
            }
        }
    }
    Some(windows)
}

async fn google_ultra_windows(
    client: &StatsClient,
    source: &ProviderSource,
) -> Result<Vec<ProviderWindow>, SourceStatsStatus> {
    let headers = crate::providers::partner::client::grant_headers(
        crate::providers::partner::Provider::GoogleUltra,
        &source.api_key,
        &source.id,
    );
    let body = client
        .get_with_headers("/v1alpha:getUsagePerUserQuota", false, true, headers)
        .await?;
    google_ultra_quota(&body).ok_or(SourceStatsStatus::InvalidResponse)
}

fn google_ultra_quota(body: &Value) -> Option<Vec<ProviderWindow>> {
    let remaining = body
        .get("remainingPercentage")
        .or_else(|| body.get("remaining_percentage"));
    let reset = body.get("resetTime").or_else(|| body.get("reset_time"));
    let reset_at_ms = match reset {
        Some(Value::Null) | None => None,
        Some(Value::String(raw)) if raw.trim().is_empty() => None,
        Some(Value::String(raw)) => Some(kimi_reset(&Value::String(raw.clone()))?),
        Some(_) => return None,
    };
    let (remaining, exhausted) = match remaining {
        Some(Value::Null) | None => {
            // Proto3 JSON may omit a zero scalar when resetTime is present.
            if reset_at_ms.is_some() {
                (0, true)
            } else {
                return None;
            }
        }
        Some(value) => {
            let percent = value.as_f64()?;
            if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
                return None;
            }
            let exhausted = percent <= 0.0;
            let remaining = if percent >= 100.0 {
                10_000
            } else if exhausted {
                0
            } else {
                // Keep a positive sub-basis-point remainder from becoming a
                // confirmed zero; 0.005% is still available quota.
                ((percent * 100.0).floor() as u64).clamp(1, 9_999)
            };
            (remaining, exhausted)
        }
    };
    Some(vec![ProviderWindow {
        model: None,
        period_seconds: None,
        unit: ProviderQuotaUnit::BasisPoints,
        limit: 10_000,
        remaining,
        reset_at_ms,
        attribution: WindowAttribution {
            origin: Some(QuotaOrigin::ProviderCounter),
            funding: Some(QuotaFunding::Included),
            confirmed_exhaustion: exhausted,
            ..Default::default()
        },
        retained_at_ms: None,
    }])
}

async fn antigravity_windows(
    client: &StatsClient,
    source: &ProviderSource,
) -> Result<Vec<ProviderWindow>, SourceStatsStatus> {
    let headers = crate::providers::partner::client::grant_headers(
        crate::providers::partner::Provider::Antigravity,
        &source.api_key,
        &source.id,
    );
    let payload = match crate::providers::partner::antigravity_project(&source.api_key) {
        Some(project) => serde_json::json!({ "project": project }),
        None => serde_json::json!({}),
    };
    let body = client
        .post_json_with_headers(
            "/v1internal:fetchAvailableModels",
            false,
            true,
            headers.clone(),
            &payload,
        )
        .await?;
    let mut windows = antigravity_models(&body).ok_or(SourceStatsStatus::InvalidResponse)?;
    let mut models = source.models.clone();
    for window in &windows {
        if let Some(model) = &window.model
            && !models.iter().any(|known| known.eq_ignore_ascii_case(model))
        {
            models.push(model.clone());
        }
    }
    if let Ok(summary) = client
        .post_json_with_headers(
            "/v1internal:retrieveUserQuotaSummary",
            false,
            true,
            headers,
            &payload,
        )
        .await
        && let Some(extra) = antigravity_summary(&summary, &models)
    {
        windows.extend(extra);
    }
    windows.retain(ProviderWindow::valid);
    if windows.is_empty() || windows.len() > ProviderQuota::MAX_WINDOWS {
        return Err(SourceStatsStatus::InvalidResponse);
    }
    Ok(windows)
}

fn count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn kimi_reset(raw: &Value) -> Option<u64> {
    chrono::DateTime::parse_from_rfc3339(raw.as_str()?)
        .ok()?
        .timestamp_millis()
        .try_into()
        .ok()
}

fn kimi_window(detail: &Value, period_seconds: Option<u64>) -> Option<ProviderWindow> {
    let limit = count(&detail["limit"])?;
    let remaining = match (detail.get("remaining"), detail.get("used")) {
        (Some(left), Some(used)) if count(left)?.checked_add(count(used)?)? != limit => {
            return None;
        }
        (Some(left), _) => count(left)?,
        (_, Some(used)) => limit.checked_sub(count(used)?)?,
        _ => return None,
    };
    let reset_at_ms = match detail.get("resetTime") {
        Some(raw) => Some(kimi_reset(raw)?),
        None => None,
    };
    Some(ProviderWindow {
        model: None,
        period_seconds,
        unit: ProviderQuotaUnit::Credits,
        limit,
        remaining,
        reset_at_ms,
        attribution: WindowAttribution {
            origin: Some(QuotaOrigin::SubscriptionUsage),
            funding: Some(QuotaFunding::Included),
            // Only classify a window the API actually returned. New plans
            // have no weekly window and `usage` does not identify a period.
            period: match period_seconds {
                Some(18_000) => Some(QuotaPeriod::Rolling),
                Some(604_800) => Some(QuotaPeriod::Fixed),
                _ => None,
            },
            ..Default::default()
        },
        retained_at_ms: None,
    })
}

// Keep enforced credit counters authoritative, even if malformed. A managed
// summary must never turn a contradictory counter into permission to spend.
fn kimi(body: &Value) -> Option<Vec<ProviderWindow>> {
    if body.get("usage").is_none() && body.get("limits").is_none() {
        return kimi_summaries(&body["usages"]);
    }
    let mut windows = Vec::new();
    if let Some(usage) = body.get("usage") {
        windows.push(kimi_window(usage, None)?);
    }
    if let Some(limits) = body.get("limits") {
        for item in limits.as_array()? {
            let window = &item["window"];
            let scale = match window["timeUnit"].as_str()? {
                "TIME_UNIT_MINUTE" => 60,
                "TIME_UNIT_HOUR" => 3600,
                "TIME_UNIT_DAY" => 86400,
                "TIME_UNIT_SECOND" => 1,
                _ => return None,
            };
            let seconds = count(&window["duration"])?.checked_mul(scale)?;
            windows.push(kimi_window(&item["detail"], Some(seconds))?);
        }
    }
    (!windows.is_empty()).then_some(windows)
}

fn kimi_summaries(usages: &Value) -> Option<Vec<ProviderWindow>> {
    // month_code is a breakdown of month_total, not a second allowance.
    // No inferred month length, weekly refill, or paid booster balance.
    let mut windows = Vec::new();
    for (key, seconds, period) in [
        ("limit_5h", Some(18_000), QuotaPeriod::Rolling),
        ("limit_7d", Some(604_800), QuotaPeriod::Fixed),
        ("limit_month_total", None, QuotaPeriod::Fixed),
    ] {
        let Some(entry) = usages.get(key) else {
            continue;
        };
        // Unlike exact counts, a ratio needs an identifiable reset window.
        let reset = kimi_reset(&entry["reset_time"]).filter(|at| *at != 0)?;
        windows.push(ProviderWindow {
            model: None,
            period_seconds: seconds,
            unit: ProviderQuotaUnit::BasisPoints,
            limit: 10_000,
            remaining: kimi_ratio_remaining(&entry["used_ratio"])?,
            reset_at_ms: Some(reset),
            attribution: WindowAttribution {
                origin: Some(QuotaOrigin::SubscriptionUsage),
                funding: Some(QuotaFunding::Included),
                period: Some(period),
                bucket: seconds.is_none().then(|| "month-total".to_owned()),
                ..Default::default()
            },
            retained_at_ms: None,
        });
    }
    (!windows.is_empty()).then_some(windows)
}

// Round usage up, not remaining headroom. Parse decimals directly to avoid
// crossing a reserve boundary through floating point rounding.
fn kimi_ratio_remaining(value: &Value) -> Option<u64> {
    let text = match value {
        Value::Number(n) => n.as_str(),
        Value::String(s) => s,
        _ => return None,
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if text.ends_with('.') || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match whole {
        "1" if fraction.bytes().all(|b| b == b'0') => Some(0),
        "0" => {
            let mut digits = fraction.bytes();
            let mut used = 0;
            for _ in 0..4 {
                used = used * 10 + u64::from(digits.next().unwrap_or(b'0') - b'0');
            }
            Some(10_000 - used - u64::from(digits.any(|b| b != b'0')))
        }
        _ => None,
    }
}

fn basis_points(value: &Value) -> Option<u64> {
    let number;
    let text = match value {
        Value::Number(n) => {
            number = n.to_string();
            &number
        }
        Value::String(s) => s.strip_suffix('%').unwrap_or(s),
        _ => return None,
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 2
        || text.ends_with('.')
    {
        return None;
    }
    let points = whole.parse::<u64>().ok()?.checked_mul(100)?;
    let extra = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.parse::<u64>().ok()?,
    };
    points.checked_add(extra).filter(|value| *value <= 10_000)
}

fn minimax(body: &Value, models: &[String]) -> Option<Vec<ProviderWindow>> {
    if let Some(status) = body.pointer("/base_resp/status_code")
        && count(status)? != 0
    {
        return None;
    }
    let mut windows = Vec::new();
    for row in body["model_remains"].as_array()? {
        let name = row["model_name"].as_str()?;
        if ["interval", "weekly"].iter().any(|period| {
            row.get(format!("current_{period}_status")).is_some()
                || row.get(format!("current_{period}_used_percent")).is_some()
        }) {
            if name != "general"
                || body["model_remains"].as_array()?.len() != 1
                || count(body.pointer("/base_resp/status_code")?)? != 0
            {
                return None;
            }
            return minimax_general(row, models);
        }
        let group = (name == "MiniMax-M*").then(|| "minimax-m".to_owned());
        let scopes = match name {
            "general" => vec![None],
            // Resolve a provider family at read time, never use wildcard
            // matching on user input or create a model from quota evidence.
            "MiniMax-M*" => models
                .iter()
                .filter(|m| {
                    m.get(..9)
                        .is_some_and(|s| s.eq_ignore_ascii_case("MiniMax-M"))
                        && m.as_bytes().get(9).is_some_and(u8::is_ascii_digit)
                        && crate::is_valid_model_id(m)
                })
                .take(ProviderQuota::MAX_WINDOWS + 1)
                .map(|m| Some(m.clone()))
                .collect(),
            id if crate::is_valid_model_id(id) && !id.contains('*') => vec![Some(id.to_owned())],
            _ => continue,
        };
        for (name, end, period) in [
            ("interval", "end_time", 18_000),
            ("weekly", "weekly_end_time", 604_800),
        ] {
            let total = match row.get(format!("current_{name}_total_count")) {
                Some(value) => Some(count(value)?),
                None => None,
            };
            if total == Some(0) {
                continue;
            }
            // usage_count alone does not tell us which side of the
            // allowance was counted. Never use it for a paid transition.
            let (unit, limit, remaining) = match (
                total,
                row.get(format!("current_{name}_remaining_count")),
                row.get(format!("current_{name}_remaining_percent")),
            ) {
                (Some(total), Some(left), _) => (ProviderQuotaUnit::Credits, total, count(left)?),
                (_, _, Some(percent)) => (
                    ProviderQuotaUnit::BasisPoints,
                    10_000,
                    basis_points(percent)?,
                ),
                _ => continue,
            };
            let reset_at_ms = match row.get(end) {
                Some(raw) => Some(count(raw)?),
                None => None,
            };
            if remaining > limit || windows.len() + scopes.len() > ProviderQuota::MAX_WINDOWS {
                return None;
            }
            windows.extend(scopes.iter().map(|model| ProviderWindow {
                model: model.clone(),
                period_seconds: Some(period),
                unit,
                limit,
                remaining,
                reset_at_ms,
                attribution: WindowAttribution {
                    group: group.clone(),
                    bucket: Some(name.into()),
                    period: (name == "interval").then_some(QuotaPeriod::Rolling),
                    origin: Some(QuotaOrigin::PlanRemains),
                    funding: Some(QuotaFunding::Included),
                    confirmed_exhaustion: false,
                },
                retained_at_ms: None,
            }));
        }
    }
    (!windows.is_empty()).then_some(windows)
}

// The current M Plan `remains_percent` contract has a single pool. Its
// weekly budget covers all models. Only the 5-hour counter has exceptions.
fn minimax_general(row: &Value, models: &[String]) -> Option<Vec<ProviderWindow>> {
    let mut windows = Vec::new();
    for (name, end, seconds) in [
        ("weekly", "weekly_end_time", 604_800),
        ("interval", "end_time", 18_000),
    ] {
        let status = count(row.get(format!("current_{name}_status"))?)?;
        match status {
            3 => continue, // no limit, not a zero balance
            1 | 2 => {}
            _ => return None,
        }
        let used = basis_points(row.get(format!("current_{name}_used_percent"))?)?;
        if basis_points(row.get(format!("current_{name}_total_percent"))?)? != 10_000 {
            return None;
        }
        let reset_at_ms = count(row.get(end)?)?;
        if status == 2 && reset_at_ms == 0 {
            return None;
        }
        let window = ProviderWindow {
            model: None,
            period_seconds: Some(seconds),
            unit: ProviderQuotaUnit::BasisPoints,
            limit: 10_000,
            remaining: if status == 2 { 0 } else { 10_000 - used },
            reset_at_ms: (reset_at_ms != 0).then_some(reset_at_ms),
            attribution: WindowAttribution {
                origin: Some(QuotaOrigin::PlanRemains),
                funding: Some(QuotaFunding::Included),
                period: Some(QuotaPeriod::Fixed),
                bucket: Some(name.to_owned()),
                confirmed_exhaustion: status == 2,
                ..Default::default()
            },
            retained_at_ms: None,
        };
        if name == "weekly" {
            windows.push(window);
            continue;
        }
        // Expand only against the source's observed model IDs. Do not
        // disable every model when the narrower window is exhausted.
        for id in models {
            if !KeyConnector::MinimaxPlan.allows_model(id)
                || weekly_only(id)
                || !crate::is_valid_model_id(id)
            {
                continue;
            }
            if windows.len() >= ProviderQuota::MAX_WINDOWS {
                return None;
            }
            let mut scoped = window.clone();
            scoped.model = Some(id.clone());
            scoped.attribution.group = Some("minimax-interval".into());
            windows.push(scoped);
        }
    }
    (!windows.is_empty()).then_some(windows)
}

// The usage rules name model families, while /v1/models returns API IDs.
// Match exact IDs from /docs/faq/models, not substrings of a custom alias.
fn weekly_only(id: &str) -> bool {
    [
        "MiniMax-M4",
        "DeepSeek-Flash",
        "MiniMax-H3",
        "MiniMax-H3-Highspeed",
        "MiniMax-H3-Lite",
        "MiniMax-H3-Max",
        "MiniMax-Hailuo-2.3",
        "MiniMax-Hailuo-2.3-Fast",
        "MiniMax-Hailuo-02",
        "T2V-01",
        "T2V-01-Director",
        "I2V-01",
        "I2V-01-live",
        "I2V-01-Director",
        "S2V-01",
        "MiniMax-H3-Image",
        "MiniMax-H3-Image-Highspeed",
        "image-01",
        "image-01-live",
    ]
    .iter()
    .any(|name| id.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn subscription_https_reads_are_bound_to_the_plan_and_do_not_publish_failed_counters() {
        use crate::providers::auth_fixture::{Exchange, peer};
        use SourceStatsStatus as Status;
        for (connector, host, root, route, key, ok) in [
            (
                KeyConnector::KimiCode,
                "api.kimi.ai",
                "/coding/v1",
                "GET /coding/v1/usages",
                "sk-kimi-synthetic",
                json!({"usage":{"limit":40,"remaining":10}}),
            ),
            (
                KeyConnector::KimiCode,
                "api.kimi.com",
                "/coding/v1",
                "GET /coding/v1/usages",
                "sk-kimi-synthetic",
                json!({"usage":{"limit":40,"used":30}}),
            ),
            (
                KeyConnector::MinimaxPlan,
                "api.minimax.io",
                "/anthropic/v1",
                "GET /backend/account/token_plan/remains_percent",
                "sk-cp-synthetic",
                json!({"base_resp":{"status_code":0},"model_remains":[{
                    "model_name":"general","current_interval_status":3,
                    "current_weekly_status":1,"current_weekly_used_percent":"75%",
                    "current_weekly_total_percent":"100%","weekly_end_time":1000
                }]}),
            ),
        ] {
            let source = ProviderSource {
                id: "synthetic".into(),
                name: "synthetic".into(),
                api_key: key.into(),
                base_url: format!("https://{host}{root}"),
                wire_api: crate::WireApi::Messages,
                models: vec!["test".into()],
                proxy_url: None,
            };
            let access = KeyAccess {
                connector,
                extra_usage_disabled: true,
                reserve_basis_points: 0,
                grant_expires_at_ms: None,
            };
            let statuses = [
                (200, Status::Available),
                (401, Status::Unauthorized),
                (403, Status::Unauthorized),
                (429, Status::RateLimited),
                (503, Status::Unavailable),
                (200, Status::InvalidResponse),
            ];
            let steps = statuses.map(|(code, expected)| {
                let body = if expected == Status::Available {
                    ok.clone()
                } else {
                    json!({"secret":key})
                };
                (host, route, code, body)
            });
            let (client, server) = peer(steps.into()).await;
            let scope = ManagementHttpScope::hosted(std::sync::Arc::new(Exchange(client)));
            let mut wrong = source.clone();
            wrong.base_url = "https://unrelated.invalid/v1".into();
            let rejected = read_subscription_stats(access, &wrong, scope.clone()).await;
            assert!(rejected.read_value.is_err());
            for (_, expected) in statuses {
                let stats = read_subscription_stats(access, &source, scope.clone())
                    .await
                    .read_value
                    .unwrap()
                    .observed(None, 100);
                assert_eq!(stats.status, expected);
                assert!(!serde_json::to_string(&stats).unwrap().contains(key));
                if expected == Status::Available {
                    let q = stats.subscription_quota().unwrap();
                    assert_eq!(q.reading("test", 105, 30, 0).remaining, Some(2500));
                } else {
                    assert!(stats.subscription_quota().is_none());
                }
            }
            for request in server.await.unwrap() {
                assert!(request.body.is_empty());
                assert!(request.headers.lines().any(|line| {
                    line.eq_ignore_ascii_case(&format!("authorization: Bearer {key}"))
                }));
            }
        }
    }

    #[test]
    fn an_old_zero_is_replaced_only_by_an_unambiguous_included_counter() {
        let stats = |left| {
            let mut result = SourceProviderStats::empty(
                SourceStatsProvider::MinimaxPlan,
                SourceStatsStatus::Available,
            );
            result.balance_kind = SourceBalanceKind::Subscription;
            let counter = json!({"model_remains":[{
                "model_name":"general","current_interval_total_count":100,
                "current_interval_remaining_count":left,"end_time":900
            }]});
            result.quota_windows = minimax(&counter, &[]).unwrap();
            result
        };
        let mut legacy = stats(0).observed(None, 100);
        legacy.quota_windows[0].attribution = WindowAttribution::default();
        let wait = |s: SourceProviderStats| {
            s.observed(Some(&legacy), 120)
                .subscription_quota()
                .unwrap()
                .reading("m", 130, 500, 0)
                .wait_until
        };
        assert_eq!(wait(stats(10)), None);
        let mut paid = stats(20);
        paid.quota_windows[0].attribution.funding = Some(QuotaFunding::PaidCredits);
        assert_eq!(wait(paid), Some(900));
        let mut ambiguous = stats(30);
        let mut other = ambiguous.quota_windows[0].clone();
        other.attribution.bucket = Some("other".into());
        ambiguous.quota_windows.push(other);
        assert_eq!(wait(ambiguous), Some(900));
    }

    #[test]
    fn rebuilding_from_failed_stats_keeps_the_block_but_not_permission_to_spend() {
        let provider = SourceStatsProvider::KimiCode;
        let mut good = SourceProviderStats::empty(provider, SourceStatsStatus::Available);
        good.balance_kind = SourceBalanceKind::Subscription;
        good.quota_windows = kimi(&json!({
            "usage":{"limit":100, "remaining":0, "resetTime":"2026-12-21T00:00:00Z"},
            "limits":[{"window":{"duration":300, "timeUnit":"TIME_UNIT_MINUTE"},
                       "detail":{"limit":100, "remaining":45}}]
        }))
        .unwrap();
        let good = good.observed(None, 100);
        let failed = SourceProviderStats::empty(provider, SourceStatsStatus::RateLimited)
            .observed(Some(&good), 101);
        assert!(failed.stale);
        assert_eq!(failed.quota_windows, good.quota_windows);
        let quota = failed.subscription_quota().unwrap();
        let reading = quota.reading("model", 102, 1000, 50);
        assert!(reading.wait_until.is_some());
        assert!(reading.reserve_blocked && !reading.confirmed_empty);
        assert_eq!(reading.remaining, None);
    }

    #[test]
    fn usage_counters_override_unreliable_summaries_and_do_not_invent_periods() {
        let mut payload = json!({
            "usage":{"limit":"100", "used":"100", "resetTime":"2026-12-21T00:00:00Z"},
            "limits":[{"window":{"duration":300, "timeUnit":"TIME_UNIT_MINUTE"},
                       "detail":{"limit":100, "remaining":45}}],
            "usages":{"limit_7d":{"used_ratio":0}}
        });
        let windows = kimi(&payload).unwrap();
        assert_eq!(windows[0].remaining, 0);
        assert_eq!(windows[0].period_seconds, None);
        assert!(windows[0].reset_at_ms.is_some());
        assert_eq!(windows[1].period_seconds, Some(18_000));
        assert_eq!(windows[1].attribution.period, Some(QuotaPeriod::Rolling));
        assert_eq!(windows[0].attribution.period, None);
        payload["usage"]["remaining"] = json!(5);
        assert!(kimi(&payload).is_none());
        assert!(kimi(&json!({"usages":{"limit_5h":{"used_ratio":0}}})).is_none());
    }

    #[test]
    fn kimi_managed_ratios_track_only_enforced_windows_and_never_prove_paid_fallback() {
        let reset = "2030-01-01T00:00:00Z";
        let mut body = json!({"usages":{
            "limit_5h":{"used_ratio":"0.20201","reset_time":reset},
            "limit_month_total":{"used_ratio":1,"reset_time":reset},
            "limit_month_code":{"used_ratio":0.45,"reset_time":reset}
        }, "boosterWallet":{"balance":{"amountLeft":100}}});
        let windows = kimi(&body).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].unit, ProviderQuotaUnit::BasisPoints);
        assert_eq!(windows[0].remaining, 7979);
        assert_eq!(windows[0].period_seconds, Some(18_000));
        assert_eq!(windows[1].period_seconds, None);
        assert_eq!(
            windows[1].attribution.bucket.as_deref(),
            Some("month-total")
        );
        let quota = ProviderQuota {
            observed_at_ms: 1,
            windows,
        };
        let reading = quota.reading("model", 2, 500, 100);
        assert_eq!(reading.wait_until, Some(1_893_456_000_000));
        assert!(reading.reserve_blocked && !reading.confirmed_empty);
        body["usages"]["limit_7d"] = json!({"used_ratio":0.3,"reset_time":reset});
        let legacy = kimi(&body).unwrap();
        assert_eq!(legacy[1].remaining, 7000);
        assert_eq!(legacy[1].period_seconds, Some(604_800));
        for bad in [json!(1.00001), json!(-1), json!("0.2%"), json!(null)] {
            body["usages"]["limit_5h"]["used_ratio"] = bad;
            assert!(kimi(&body).is_none());
        }
        body["usages"]["limit_5h"]["used_ratio"] = json!(0);
        assert_eq!(kimi(&body).unwrap()[0].remaining, 10_000);
        body["usages"]["limit_7d"]["reset_time"] = json!("invalid");
        assert!(kimi(&body).is_none());
        body["usages"]["limit_7d"]["reset_time"] = json!(reset);
        body["usage"] = json!({"limit":5,"remaining":4,"used":2});
        assert!(kimi(&body).is_none());
        body["usage"]["used"] = json!(1);
        let exact = kimi(&body).unwrap();
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].unit, ProviderQuotaUnit::Credits);
        assert_eq!(exact[0].remaining, 4);
    }

    #[test]
    fn kimi_does_not_invent_weekly_quota_or_refresh_a_missing_limit() {
        let mut body = json!({"limits":[
            {"window":{"duration":5,"timeUnit":"TIME_UNIT_HOUR"},
             "detail":{"limit":200,"remaining":160}},
            {"window":{"duration":7,"timeUnit":"TIME_UNIT_DAY"},
             "detail":{"limit":700,"remaining":0,"resetTime":"2026-12-21T00:00:00Z"}}
        ]});
        let stats = |body: &Value| {
            let mut s = SourceProviderStats::empty(
                SourceStatsProvider::KimiCode,
                SourceStatsStatus::Available,
            );
            s.balance_kind = SourceBalanceKind::Subscription;
            s.quota_windows = kimi(body).unwrap();
            s
        };
        let legacy = stats(&body).observed(None, 100);
        assert_eq!(
            legacy.quota_windows[1].attribution.period,
            Some(QuotaPeriod::Fixed)
        );
        let reset = legacy.quota_windows[1].reset_at_ms.unwrap();
        body["limits"].as_array_mut().unwrap().pop();
        let new = stats(&body).observed(None, 110);
        assert_eq!(new.quota_windows.len(), 1);
        let partial = stats(&body).observed(Some(&legacy), 110);
        let q = partial.subscription_quota().unwrap();
        let r = q.reading("model", 111, 500, 0);
        assert_eq!(r.wait_until, Some(reset));
        assert!(!r.confirmed_empty);
        let summary = json!({"usages":{"limit_5h":{
            "used_ratio":0.5,"reset_time":"2026-12-20T00:00:00Z"
        }}});
        let switched = stats(&summary).observed(Some(&partial), 120);
        let q = switched.subscription_quota().unwrap();
        assert_eq!(q.windows[1].retained_at_ms, Some(100));
        let r = q.reading("model", 121, 500, 0);
        assert_eq!(r.wait_until, Some(reset));
        assert!(!r.confirmed_empty);
        let refreshed = stats(&body).observed(Some(&switched), reset);
        assert_eq!(refreshed.quota_windows, new.quota_windows);
    }

    #[test]
    fn shared_and_exact_model_windows_are_separate() {
        let payload = json!({"model_remains":[
            {"model_name":"general","current_interval_remaining_percent":72},
            {"model_name":"model-a","current_weekly_remaining_percent":0},
            {"model_name":"model-b","current_interval_usage_count":0}
        ]});
        let windows = minimax(&payload, &[]).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining, 7200);
        assert_eq!(windows[0].model, None);
        assert_eq!(windows[1].model.as_deref(), Some("model-a"));
        assert_eq!(windows[1].remaining, 0);
        let empty = json!({"model_remains":[{
            "model_name":"general",
            "current_interval_total_count":0,
            "current_interval_remaining_percent":13
        }]});
        assert!(minimax(&empty, &[]).is_none());
    }

    #[test]
    fn m_plan_separates_used_percent_exhaustion_and_weekly_only_models() {
        let ids = [
            "MiniMax-M3.1-Flash",
            "MiniMax-M4",
            "DeepSeek-Flash",
            "MiniMax-H3-Image",
            "MiniMax-H3-Max",
            "MiniMax-Hailuo-2.3",
            "i2v-01-live",
            "image-01",
        ]
        .map(String::from);
        assert!(!weekly_only("MiniMax-H3-Image-alias"));
        let mut data = json!({"base_resp":{"status_code":0}, "model_remains":[{
            "model_name":"general",
            "current_interval_used_percent":"100%", "current_interval_total_percent":"100%",
            "current_interval_status":1, "end_time":500,
            "current_weekly_used_percent":"19.25%", "current_weekly_total_percent":"100%",
            "current_weekly_status":1, "weekly_end_time":1000
        }]});
        let quota = |data: &Value| {
            let q = ProviderQuota {
                observed_at_ms: 50,
                windows: minimax(data, &ids).unwrap(),
            };
            assert!(q.valid());
            q
        };
        let q = quota(&data);
        assert_eq!(q.windows.len(), 2);
        let r = q.reading(&ids[0], 100, 200, 0);
        assert_eq!(r.wait_until, Some(500));
        assert!(!r.confirmed_empty, "rounded 100% is not a denial");
        data["model_remains"][0]["current_interval_status"] = json!(2);
        let q = quota(&data);
        assert!(q.reading(&ids[0], 100, 200, 0).confirmed_empty);
        assert!(!q.reading(&ids[0], 300, 200, 0).confirmed_empty);
        for model in &ids[1..] {
            let r = q.reading(model, 100, 200, 0);
            assert_eq!(r.remaining, Some(8075));
            assert!(!r.confirmed_empty && r.wait_until.is_none());
        }
        data["model_remains"][0]["current_interval_status"] = json!(3);
        data["model_remains"][0]["current_weekly_status"] = json!(2);
        data["model_remains"][0]["current_weekly_used_percent"] = json!("100%");
        let q = quota(&data);
        assert_eq!(q.windows.len(), 1);
        for model in &ids {
            assert!(q.reading(model, 100, 200, 0).confirmed_empty);
            assert!(!q.reading(model, 1000, 2000, 0).confirmed_empty);
        }
        data["model_remains"][0]["current_weekly_status"] = json!(4);
        assert!(minimax(&data, &ids).is_none());
        data["base_resp"]["status_code"] = json!(1016);
        assert!(minimax(&data, &ids).is_none());
    }

    #[tokio::test]
    async fn antigravity_quota_reads_model_and_window_buckets_with_device_identity() {
        use crate::providers::auth_fixture::{Exchange, peer};
        use crate::providers::partner::Provider;
        let key = format!(
            "{}google.antigravity_pkce:project-id:synthetic-token",
            crate::providers::partner::PREFIX
        );
        let source = ProviderSource {
            id: "antigravity-source".into(),
            name: "Antigravity".into(),
            api_key: key.clone(),
            base_url: "https://cloudcode-pa.googleapis.com/v1internal".into(),
            wire_api: crate::WireApi::Gemini,
            models: vec!["gemini-3-pro".into(), "claude-sonnet".into()],
            proxy_url: None,
        };
        let access = KeyAccess {
            connector: KeyConnector::Partner(Provider::Antigravity),
            extra_usage_disabled: true,
            reserve_basis_points: 0,
            grant_expires_at_ms: Some(100),
        };
        let reset = "2030-01-01T00:00:00Z";
        let models = json!({"models":{
            "gemini-3-pro":{"quotaInfo":{"remainingFraction":0.5,"resetTime":reset}},
            "claude-sonnet":{"quotaInfo":{"remainingFraction":0.0,"resetTime":reset}},
            "gemini-3-flash":{}
        }});
        let summary = json!({"groups":[
            {"displayName":"Gemini","buckets":[
                {"window":"5h","remainingFraction":0.4,"resetTime":reset},
                {"window":"weekly","remainingFraction":0.8,"resetTime":reset}
            ]},
            {"displayName":"Claude","buckets":[
                {"window":"5h","remainingFraction":0.0,"resetTime":reset},
                {"window":"weekly","remainingFraction":0.5,"resetTime":reset}
            ]}
        ]});
        let (client, server) = peer(vec![
            (
                "cloudcode-pa.googleapis.com",
                "POST /v1internal:fetchAvailableModels",
                200,
                models,
            ),
            (
                "cloudcode-pa.googleapis.com",
                "POST /v1internal:retrieveUserQuotaSummary",
                200,
                summary,
            ),
        ])
        .await;
        let scope = ManagementHttpScope::hosted(std::sync::Arc::new(Exchange(client)));
        let stats = read_subscription_stats(access, &source, scope)
            .await
            .read_value
            .unwrap()
            .observed(None, 100);
        assert_eq!(stats.provider, SourceStatsProvider::Antigravity);
        assert_eq!(stats.status, SourceStatsStatus::Available);
        assert_eq!(stats.balance_kind, SourceBalanceKind::Subscription);
        let quota = stats.subscription_quota().unwrap();
        assert!(quota.valid());
        let gemini: Vec<_> = quota
            .windows
            .iter()
            .filter(|w| w.model.as_deref() == Some("gemini-3-pro"))
            .collect();
        assert!(
            gemini
                .iter()
                .any(|w| w.period_seconds.is_none() && w.remaining == 5000)
        );
        assert!(
            gemini
                .iter()
                .any(|w| w.period_seconds == Some(18_000) && w.remaining == 4000)
        );
        assert!(
            gemini
                .iter()
                .any(|w| w.period_seconds == Some(604_800) && w.remaining == 8000)
        );
        assert_eq!(
            quota.reading("gemini-3-pro", 105, 30, 0).remaining,
            Some(4000)
        );
        let claude = quota.reading("claude-sonnet", 105, 30, 0);
        assert_eq!(claude.remaining, Some(0));
        assert!(claude.confirmed_empty);
        assert!(claude.wait_until.is_some());
        assert!(
            !serde_json::to_string(&stats)
                .unwrap()
                .contains("synthetic-token")
        );
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert!(request.headers.contains("Bearer synthetic-token"));
            assert!(request.headers.contains("x-client-name: antigravity"));
            assert!(request.headers.contains("x-machine-id: "));
            assert!(request.headers.contains("x-vscode-sessionid: "));
            assert!(!request.headers.contains(crate::providers::partner::PREFIX));
        }
        assert!(String::from_utf8_lossy(&requests[0].body).contains("\"project\":\"project-id\""));
    }

    #[test]
    fn google_ultra_quota_parses_monthly_allowance_and_proto3_zero() {
        let windows = google_ultra_quota(&json!({
            "remainingPercentage": 42.5,
            "resetTime": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].limit, 10_000);
        assert_eq!(windows[0].remaining, 4_250);
        assert_eq!(windows[0].unit, ProviderQuotaUnit::BasisPoints);
        assert_eq!(
            windows[0].attribution.origin,
            Some(QuotaOrigin::ProviderCounter)
        );
        assert!(windows[0].reset_at_ms.is_some());
        for (percent, remaining, exhausted) in [
            (100.0, 10_000, false),
            (42.5, 4_250, false),
            (0.4, 40, false),
            (0.01, 1, false),
            (0.005, 1, false),
            (0.0, 0, true),
        ] {
            let windows = google_ultra_quota(&json!({
                "remainingPercentage": percent,
                "resetTime": "2026-01-01T00:00:00Z"
            }))
            .unwrap();
            assert_eq!(windows[0].remaining, remaining, "{percent}");
            assert_eq!(
                windows[0].attribution.confirmed_exhaustion, exhausted,
                "{percent}"
            );
        }
        let exhausted = google_ultra_quota(&json!({
            "resetTime": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(exhausted[0].remaining, 0);
        assert!(exhausted[0].attribution.confirmed_exhaustion);
        assert!(google_ultra_quota(&json!({})).is_none());
        assert!(google_ultra_quota(&json!({"remainingPercentage": 101})).is_none());
        assert_eq!(
            KeyConnector::Partner(crate::providers::partner::Provider::GoogleUltra).plan_meter(),
            Some(PlanMeter::GoogleUltraQuota)
        );
        assert_eq!(
            PlanMeter::GoogleUltraQuota.counter_base("https://generativelanguage.googleapis.com"),
            "https://generativelanguage.googleapis.com"
        );
    }

    #[test]
    fn subscription_flags_cover_partner_routes_and_plan_keys_only() {
        use crate::providers::keys::{KEY_ENDPOINTS, SubscriptionKey};
        use crate::providers::partner::Provider;

        for entry in KEY_ENDPOINTS {
            assert_eq!(
                entry.subscription,
                entry.connector.subscription(),
                "{:?}",
                entry.connector
            );
        }
        for provider in Provider::ALL {
            let connector = KeyConnector::Partner(provider);
            assert!(connector.subscription(), "{provider:?}");
            for route in provider.routes() {
                assert!(route.subscription, "{provider:?}");
            }
        }
        for plan in SubscriptionKey::ALL {
            assert!(plan.connector().subscription(), "{plan:?}");
        }
        for metered in [
            KeyConnector::Openai,
            KeyConnector::Anthropic,
            KeyConnector::Gemini,
            KeyConnector::Vertex,
            KeyConnector::Xai,
            KeyConnector::Meta,
            KeyConnector::Moonshot,
            KeyConnector::Minimax,
            KeyConnector::Openrouter,
            KeyConnector::Huggingface,
        ] {
            assert!(!metered.subscription(), "{metered:?}");
        }
    }

    #[test]
    fn antigravity_fraction_rounding_never_overstates_or_zeroes_positive_quota() {
        assert_eq!(antigravity_fraction_bp(&json!(1.0)), Some((10_000, false)));
        assert_eq!(antigravity_fraction_bp(&json!(0.0)), Some((0, true)));
        assert_eq!(antigravity_fraction_bp(&json!(0.00001)), Some((1, false)));
        assert_eq!(
            antigravity_fraction_bp(&json!(0.99999)),
            Some((9_999, false))
        );
        for invalid in [json!(-0.1), json!(1.1), json!("0.5"), json!(null)] {
            assert!(antigravity_fraction_bp(&invalid).is_none());
        }
    }

    #[test]
    fn model_family_expands_only_to_configured_models_and_counts_are_exact() {
        let payload = json!({"model_remains":[
            {"model_name":"MiniMax-M*", "current_interval_remaining_percent":"13.25",
             "current_weekly_total_count":"500", "current_weekly_remaining_count":"5"},
            {"model_name":"*", "current_interval_remaining_percent":0}
        ]});
        let windows = minimax(&payload, &["MiniMax-M3".into(), "other".into()]).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].model.as_deref(), Some("MiniMax-M3"));
        assert_eq!(windows[0].remaining, 1325);
        assert_eq!((windows[1].limit, windows[1].remaining), (500, 5));
        assert!(minimax(&payload, &[]).is_none());
        for invalid in [json!(-1), json!(100.01), json!("NaN"), json!("0.001")] {
            assert!(basis_points(&invalid).is_none());
        }
    }
}
