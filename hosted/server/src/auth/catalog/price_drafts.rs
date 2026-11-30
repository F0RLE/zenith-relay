use super::*;
use crate::config::PublicPricing;
use std::{collections::BTreeMap, time::SystemTime};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestDrafts {
    publisher: String,
    discount_bps: u16,
    #[serde(default, deserialize_with = "supplied_revision")]
    expected_revision: Option<revision::Digest>,
}

fn supplied_revision<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<revision::Digest>, D::Error> {
    revision::Digest::deserialize(d).map(Some)
}

impl RequestDrafts {
    fn valid(&self, revision_required: bool) -> bool {
        let publisher_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        self.discount_bps <= 10_000
            && self.expected_revision.is_some() == revision_required
            && (1..=64).contains(&self.publisher.len())
            && self.publisher != "other"
            && publisher_char(self.publisher.as_bytes()[0])
            && self
                .publisher
                .bytes()
                .all(|b| publisher_char(b) || b"-_".contains(&b))
    }
}

#[derive(Deserialize)]
struct Inventory {
    items: Vec<Identity>,
}

#[derive(Deserialize)]
struct Identity {
    model: String,
    publisher: Option<String>,
}

#[derive(Deserialize)]
struct Candidate {
    model: String,
    id: Uuid,
    revision: String,
    admitted: bool,
    enabled: bool,
    ready: bool,
    supply_ready: bool,
    sale_rule: SaleRule,
    purchase: Option<Prices>,
    draft: Option<Prices>,
}

#[derive(Deserialize)]
struct SaleRule {
    mode: String,
}

#[derive(Deserialize)]
struct Publications {
    items: Vec<Publication>,
}

#[derive(Deserialize)]
struct Publication {
    model: String,
    revision: String,
    enabled: bool,
    rates: Prices,
    pending: Option<Pending>,
}

#[derive(Deserialize)]
struct Pending {
    id: Uuid,
}

#[derive(Serialize)]
struct Row {
    model: String,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Outcome {
    Draft {
        rates: Prices,
        replaces_draft: bool,
        below_cost: bool,
        keeps_cache_read: bool,
        save_draft: bool,
        publication: PublicationStatus,
    },
    Skip {
        reason: Skip,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Skip {
    MissingReference,
    OutsidePool,
    MissingCacheRead,
    Unchanged,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PublicationStatus {
    Ready,
    AlreadyLive,
    PendingChange,
    NoticeRequired,
    SupplyRequired,
}

#[derive(Serialize)]
struct Change {
    model: String,
    item: Uuid,
    revision: i64,
    rates: Prices,
    expires_at_s: u64,
    save_draft: bool,
    publication: Option<Publish>,
    pending: Option<Uuid>,
}

#[derive(Serialize)]
struct Publish {
    head_revision: Option<i64>,
    save_before_publish: bool,
}

#[derive(Serialize)]
struct PublicationWrite {
    item: Uuid,
    revision: i64,
    rates: Prices,
    expires_at_s: u64,
    #[serde(flatten)]
    publication: Publish,
}

#[derive(Default)]
struct Plan {
    rows: Vec<Row>,
    changes: Vec<Change>,
}

enum Failure {
    Invalid,
    Denied,
    Changed,
    Unavailable,
}

impl Failure {
    fn response(self) -> Response {
        match self {
            Self::Invalid => http::error(
                StatusCode::BAD_REQUEST,
                "invalid_price_drafts",
                "Invalid publisher or discount.",
            ),
            Self::Denied => denied(),
            Self::Changed => http::error(
                StatusCode::CONFLICT,
                "price_drafts_changed",
                "Calculate prices again.",
            ),
            Self::Unavailable => unavailable(),
        }
    }
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        match error.as_database_error().and_then(|e| e.code()).as_deref() {
            Some("40001" | "40P01" | "55P03" | "RH005" | "RH006") => Self::Changed,
            _ => Self::Unavailable,
        }
    }
}

fn now_s() -> Result<u64, Failure> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|now| now.as_secs())
        .map_err(|_| Failure::Unavailable)
}

fn plan(
    inventory: Inventory,
    candidates: &[Candidate],
    publications: Publications,
    pricing: &PublicPricing,
    request: &RequestDrafts,
    now: u64,
) -> Result<Plan, Failure> {
    if inventory.items.len() > 128 || candidates.len() > 128 || publications.items.len() > 160 {
        return Err(Failure::Unavailable);
    }
    let published = publications
        .items
        .into_iter()
        .map(|item| (item.model.clone(), item))
        .collect::<BTreeMap<_, _>>();
    let mut by_model = BTreeMap::<&str, Vec<&Candidate>>::new();
    for row in candidates {
        by_model.entry(&row.model).or_default().push(row);
    }
    let mut plan = Plan::default();
    for item in inventory
        .items
        .into_iter()
        .filter(|item| item.publisher.as_deref() == Some(request.publisher.as_str()))
    {
        let candidates = by_model
            .get(item.model.as_str())
            .map_or(&[][..], Vec::as_slice);
        let outcome = match quote(
            &item.model,
            candidates,
            published.get(&item.model),
            pricing,
            request.discount_bps,
            now,
        )? {
            Ok((outcome, change)) => {
                plan.changes.push(change);
                outcome
            }
            Err(reason) => Outcome::Skip { reason },
        };
        plan.rows.push(Row {
            model: item.model,
            outcome,
        });
    }
    plan.changes.sort_unstable_by_key(|change| change.item);
    Ok(plan)
}

fn quote(
    model: &str,
    candidates: &[&Candidate],
    published: Option<&Publication>,
    pricing: &PublicPricing,
    bps: u16,
    now: u64,
) -> Result<Result<(Outcome, Change), Skip>, Failure> {
    let Some(reference) = pricing.reference(model, now) else {
        return Ok(Err(Skip::MissingReference));
    };
    // Prefer the admitted live anchor. Saving a sale review is model-wide,
    // so additional suppliers for the same model need no write.
    let Some(basis) = candidates
        .iter()
        .copied()
        .filter(|rule| rule.admitted)
        .min_by_key(|rule| (!rule.enabled, !rule.supply_ready, !rule.ready, rule.id))
    else {
        return Ok(Err(Skip::OutsidePool));
    };
    let effective = published.filter(|item| item.enabled).map(|item| item.rates);
    let prior = basis.draft.or(effective);
    let discounted = |rate: Rate| rate.discounted(bps).ok_or(Failure::Invalid);
    let cached = match reference.cached {
        Some(rate) => discounted(rate)?,
        None => match prior {
            Some(prices) => prices.cached,
            None => return Ok(Err(Skip::MissingCacheRead)),
        },
    };
    let rates = Prices {
        input: discounted(reference.input)?,
        cached,
        output: discounted(reference.output)?,
    };
    let fixed = basis.sale_rule.mode == "fixed";
    let save_draft = !fixed || prior != Some(rates);
    let pending = published
        .and_then(|item| item.pending.as_ref())
        .map(|p| p.id);
    let publication = if pending.is_some() {
        PublicationStatus::PendingChange
    } else if basis.enabled && effective == Some(rates) {
        PublicationStatus::AlreadyLive
    } else if published.is_some_and(|item| {
        rates.input > item.rates.input
            || rates.cached > item.rates.cached
            || rates.output > item.rates.output
    }) {
        PublicationStatus::NoticeRequired
    } else if !basis.supply_ready
        || candidates
            .iter()
            .any(|rule| rule.enabled && rule.id != basis.id)
    {
        PublicationStatus::SupplyRequired
    } else {
        PublicationStatus::Ready
    };
    if !save_draft && publication == PublicationStatus::AlreadyLive {
        return Ok(Err(Skip::Unchanged));
    }
    let below_cost = candidates.iter().filter(|rule| rule.admitted).any(|rule| {
        rule.purchase.is_some_and(|cost| {
            rates.input < cost.input || rates.cached < cost.cached || rates.output < cost.output
        })
    });
    let publish = if publication == PublicationStatus::Ready {
        Some(Publish {
            head_revision: published
                .map(|item| parse_revision(&item.revision).ok_or(Failure::Unavailable))
                .transpose()?,
            save_before_publish: !fixed || basis.draft != Some(rates),
        })
    } else {
        None
    };
    Ok(Ok((
        Outcome::Draft {
            rates,
            replaces_draft: save_draft
                && basis.draft.is_some()
                && (!fixed || basis.draft != effective),
            below_cost,
            keeps_cache_read: reference.cached.is_none(),
            save_draft,
            publication,
        },
        Change {
            model: model.to_owned(),
            item: basis.id,
            revision: parse_revision(&basis.revision).ok_or(Failure::Unavailable)?,
            rates,
            expires_at_s: reference.expires_at_s,
            save_draft,
            publication: publish,
            pending,
        },
    )))
}

async fn load<'e>(
    s: &App,
    tag: &hmac::Tag,
    request: &RequestDrafts,
    db: impl sqlx::PgExecutor<'e>,
) -> Result<Plan, Failure> {
    let view: Value = db::installation_scalar(
        &s.origin,
        db::current_installation_query!(closed
            "jsonb_build_array(relay_hosted.owner_model_display_order($1,$4),relay_hosted.owner_text_rules($1,$4),relay_hosted.owner_model_publications($1,$4))"
        ),
    )
    .bind(tag.as_ref())
    .fetch_one(db)
    .await?;
    let (inventory, candidates, publications): (
        Option<Inventory>,
        Option<Vec<Candidate>>,
        Option<Publications>,
    ) = serde_json::from_value(view).map_err(|_| Failure::Unavailable)?;
    let (Some(inventory), Some(candidates), Some(publications)) =
        (inventory, candidates, publications)
    else {
        return Err(Failure::Denied);
    };
    plan(
        inventory,
        &candidates,
        publications,
        &s.public_pricing,
        request,
        now_s()?,
    )
}

fn preview_revision(
    s: &App,
    tag: &hmac::Tag,
    request: &RequestDrafts,
    plan: &Plan,
) -> Result<String, Failure> {
    let admin = s.auth.as_ref().ok_or(Failure::Denied)?;
    let mut signed = hmac::Context::with_key(&admin.key);
    signed.update(b"model-price-drafts-v2");
    signed.update(tag.as_ref());
    signed.update(
        &serde_json::to_vec(&(
            &request.publisher,
            request.discount_bps,
            &plan.rows,
            &plan.changes,
        ))
        .map_err(|_| Failure::Unavailable)?,
    );
    Ok(hex::encode(signed.sign().as_ref()))
}

async fn checked_plan<'e>(
    s: &App,
    tag: &hmac::Tag,
    request: &RequestDrafts,
    db: impl sqlx::PgExecutor<'e>,
) -> Result<Plan, Failure> {
    let plan = load(s, tag, request, db).await?;
    let current = preview_revision(s, tag, request, &plan)?;
    let expected = request
        .expected_revision
        .as_ref()
        .map(revision::Digest::as_str);
    if expected != Some(current.as_str()) {
        return Err(Failure::Changed);
    }
    Ok(plan)
}

async fn apply(s: &App, tag: &hmac::Tag, request: &RequestDrafts) -> Result<Value, Failure> {
    let mut tx = s.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let plan = checked_plan(s, tag, request, &mut *tx).await?;
    let changes = plan
        .changes
        .iter()
        .filter(|change| change.save_draft)
        .collect::<Vec<_>>();
    if changes.is_empty() {
        return Err(Failure::Changed);
    }
    let writes = changes.iter().map(|change| json!({
        "model": change.model, "item": change.item, "op": Uuid::new_v4(), "revision": change.revision, "rates": change.rates,
    })).collect::<Vec<_>>();
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT relay_hosted.change_text_rule($1,$2,item,op,revision,'save',rates,NULL,NULL,NULL,NULL,NULL,NULL)
         FROM (SELECT * FROM jsonb_to_recordset($3)
             AS changes(model text,item uuid,op uuid,revision bigint,rates jsonb) ORDER BY model COLLATE \"C\") batch",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(json!(writes))
    .fetch_all(&mut *tx)
    .await?;
    if outcomes.iter().any(|result| result == "denied") {
        return Err(Failure::Denied);
    }
    let now = now_s()?;
    if outcomes.len() != changes.len()
        || outcomes.iter().any(|result| result != "applied")
        || changes.iter().any(|change| change.expires_at_s <= now)
    {
        return Err(Failure::Changed);
    }
    tx.commit().await?;
    Ok(json!({"saved": outcomes.len()}))
}

async fn publication_batch(
    s: &App,
    tag: &hmac::Tag,
    request: &RequestDrafts,
) -> Result<Vec<PublicationWrite>, Failure> {
    let batch: Vec<_> = checked_plan(s, tag, request, &s.pool)
        .await?
        .changes
        .into_iter()
        .filter_map(|change| {
            Some(PublicationWrite {
                item: change.item,
                revision: change.revision,
                rates: change.rates,
                expires_at_s: change.expires_at_s,
                publication: change.publication?,
            })
        })
        .collect();
    if batch.is_empty() {
        return Err(Failure::Changed);
    }
    Ok(batch)
}

async fn apply_publication(
    s: &App,
    tag: &hmac::Tag,
    request: &RequestDrafts,
) -> Result<Value, Failure> {
    let batch = publication_batch(s, tag, request).await?;
    match sqlx::query_scalar::<_, String>("SELECT relay_hosted.publish_text_price_batch($1,$2,$3)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(sqlx::types::Json(&batch))
        .fetch_one(&s.pool)
        .await?
        .as_str()
    {
        "applied" => Ok(json!({"published": batch.len()})),
        "denied" => Err(Failure::Denied),
        "invalid" | "conflict" => Err(Failure::Changed),
        _ => Err(Failure::Unavailable),
    }
}

enum Operation {
    Preview,
    Save,
    Publish,
}

pub(in crate::auth) async fn publish(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    handle(s, query, req, Operation::Publish).await
}

async fn preview_plan(s: &App, tag: &hmac::Tag, request: &RequestDrafts) -> Result<Value, Failure> {
    let plan = load(s, tag, request, &s.pool).await?;
    Ok(json!({"revision": preview_revision(s, tag, request, &plan)?, "rows": plan.rows}))
}

pub(in crate::auth) async fn preview(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    handle(s, query, req, Operation::Preview).await
}

pub(in crate::auth) async fn save(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    handle(s, query, req, Operation::Save).await
}

async fn handle(s: App, query: Option<String>, req: Request, operation: Operation) -> Response {
    let tag = match owner_mutation(&s, req.headers()) {
        Ok(tag) => tag,
        Err(error) => return error.response(),
    };
    if query.is_some() {
        return Failure::Invalid.response();
    }
    let revision_required = !matches!(operation, Operation::Preview);
    let Some(request) = crate::setup::credential::<RequestDrafts>(req)
        .await
        .filter(|request| request.valid(revision_required))
    else {
        return Failure::Invalid.response();
    };
    let result = match operation {
        Operation::Preview => preview_plan(&s, &tag, &request).await,
        Operation::Save => apply(&s, &tag, &request).await,
        Operation::Publish => apply_publication(&s, &tag, &request).await,
    };
    result.map_or_else(Failure::response, http::success)
}
