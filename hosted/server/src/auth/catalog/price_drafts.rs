use super::*;
use std::{collections::BTreeMap, time::SystemTime};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestDrafts {
    #[serde(default)]
    publisher: String,
    model: Option<String>,
    discount_bps: u16,
    #[serde(default)]
    include_catalog: bool,
    #[serde(default, deserialize_with = "supplied_revision")]
    expected_revision: Option<revision::Digest>,
    timing: Option<publications::PriceTiming>,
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
            && match &self.model {
                Some(model) => {
                    self.publisher.is_empty()
                        && !self.include_catalog
                        && self.discount_bps == 0
                        && zenith_relay_core::is_hosted_model_id(model)
                }
                None => {
                    (1..=64).contains(&self.publisher.len())
                        && self.publisher != "other"
                        && publisher_char(self.publisher.as_bytes()[0])
                        && self
                            .publisher
                            .bytes()
                            .all(|b| publisher_char(b) || b"-_".contains(&b))
                }
            }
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
    pool_access: PoolAccess,
    ready: bool,
    supply_ready: bool,
    wire: String,
    supplier_price: Option<SupplierPrice>,
    sale_rule: SaleRule,
    purchase_terms: Option<TextPriceTerms>,
    effective_terms: Option<TextPriceTerms>,
    draft: Option<Prices>,
}

#[derive(Deserialize)]
struct SupplierPrice {
    available: bool,
}

// The group editor changes only the three base rates. A flat retail price
// must still cover every purchase band, including retained cache-write rates.
fn above_flat_price(
    cost: &TextPriceTerms,
    rates: Prices,
    retained: Option<&TextPriceTerms>,
) -> bool {
    std::iter::once(cost)
        .chain(cost.bands.iter().map(|b| &b.rates))
        .any(|p| {
            p.input.is_some_and(|r| r > rates.input)
                || p.cached.is_some_and(|r| r > rates.cached)
                || p.output.is_some_and(|r| r > rates.output)
                || p.short
                    .zip(retained.and_then(|v| v.short))
                    .is_some_and(|(a, b)| a > b)
                || p.long
                    .zip(retained.and_then(|v| v.long))
                    .is_some_and(|(a, b)| a > b)
        })
}

#[derive(Deserialize)]
struct PoolAccess {
    enabled: bool,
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
        #[serde(skip_serializing_if = "Option::is_none")]
        catalog_base: Option<bool>,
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
    increase: bool,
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
    Past,
    Denied,
    Changed,
    Unavailable,
}

impl Failure {
    fn response(self) -> Response {
        match self {
            Self::Past => publications::PRICE_TIME_PAST.response(),
            Self::Invalid => http::error(
                StatusCode::BAD_REQUEST,
                "invalid_price_drafts",
                "Invalid pricing scope or discount.",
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
    references: &RetailReferences<'_>,
    request: &RequestDrafts,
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
        .filter(|item| match &request.model {
            Some(model) => item.model == *model,
            None => item.publisher.as_deref() == Some(request.publisher.as_str()),
        })
    {
        let candidates = by_model
            .get(item.model.as_str())
            .map_or(&[][..], Vec::as_slice);
        let publication = published.get(&item.model);
        // A default is for first publication only; it cannot replace any
        // manual draft, markup review, or published revision.
        if request.model.is_some()
            && (publication.is_some()
                || candidates
                    .iter()
                    .any(|rule| rule.draft.is_some() || rule.sale_rule.mode != "fixed"))
        {
            return Err(Failure::Changed);
        }
        let outcome = match quote(
            &item.model,
            candidates,
            publication,
            references,
            request.discount_bps,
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
    references: &RetailReferences<'_>,
    bps: u16,
) -> Result<Result<(Outcome, Change), Skip>, Failure> {
    let Some(reference) = references.get(model) else {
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
    let pending = published
        .and_then(|item| item.pending.as_ref())
        .map(|p| p.id);
    let retained = basis.effective_terms.as_ref();
    let mut affordable = false;
    let mut below_cost = false;
    for rule in candidates
        .iter()
        .filter(|rule| rule.admitted && rule.wire == basis.wire)
    {
        let Some(cost) = &rule.purchase_terms else {
            continue;
        };
        if above_flat_price(cost, rates, retained) {
            below_cost = true;
        } else if rule
            .supplier_price
            .as_ref()
            .is_some_and(|price| price.available)
        {
            affordable = true;
        }
    }
    let publication = if pending.is_some() {
        PublicationStatus::PendingChange
    } else if basis.enabled && effective == Some(rates) {
        PublicationStatus::AlreadyLive
    } else if published.is_some_and(|item| rates.any_rate_above(item.rates)) {
        PublicationStatus::NoticeRequired
    } else if !basis.supply_ready
        || !affordable
        || retained.is_some_and(|terms| !terms.bands.is_empty())
        || candidates
            .iter()
            .any(|rule| rule.enabled && rule.id != basis.id)
    {
        PublicationStatus::SupplyRequired
    } else {
        PublicationStatus::Ready
    };
    let save_draft = pending.is_none()
        && (!basis.pool_access.enabled || basis.supply_ready)
        && (!fixed || prior != Some(rates));
    if !save_draft && publication == PublicationStatus::AlreadyLive {
        return Ok(Err(Skip::Unchanged));
    }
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
            catalog_base: reference.source.is_none().then_some(true),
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
            increase: basis.enabled
                && basis.pool_access.enabled
                && publication == PublicationStatus::NoticeRequired,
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
    let references = RetailReferences::snapshot(s, request.include_catalog, now_s()?);
    plan(inventory, &candidates, publications, &references, request)
}

fn preview_revision(
    s: &App,
    tag: &hmac::Tag,
    request: &RequestDrafts,
    plan: &Plan,
) -> Result<String, Failure> {
    let admin = s.auth.as_ref().ok_or(Failure::Denied)?;
    let mut signed = hmac::Context::with_key(&admin.key);
    signed.update(b"model-price-drafts-v3");
    if request.include_catalog {
        signed.update(b":reviewed-catalog");
    }
    signed.update(tag.as_ref());
    signed.update(
        &serde_json::to_vec(&(
            &request.publisher,
            &request.model,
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
    let timing = request
        .timing
        .as_ref()
        .map(publications::PriceTiming::values);
    let writes = changes.iter().map(|change| json!({
        "model": change.model, "item": change.item, "op": Uuid::new_v4(), "revision": change.revision, "rates": change.rates,
        "timed": timing.is_some() && change.increase,
    })).collect::<Vec<_>>();
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT CASE WHEN timed THEN relay_hosted.choose_catalog_price($1,$2,item,op,revision,rates,NULL,NULL,$4,$5,'save')
           ELSE relay_hosted.change_catalog_price($1,$2,item,op,revision,'save',rates) END
         FROM (SELECT * FROM jsonb_to_recordset($3)
             AS changes(model text,item uuid,op uuid,revision bigint,rates jsonb,timed boolean) ORDER BY model COLLATE \"C\") batch",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(json!(writes))
    .bind(timing.and_then(|(time, _)| time))
    .bind(timing.map(|(_, notify)| notify))
    .fetch_all(&mut *tx)
    .await?;
    if outcomes.iter().any(|result| result == "denied") {
        return Err(Failure::Denied);
    }
    if outcomes.iter().any(|result| result == "past") {
        return Err(Failure::Past);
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
        .filter(|request| {
            request.valid(revision_required)
                && (request.timing.is_none() || matches!(operation, Operation::Save))
                && !(request.include_catalog && matches!(operation, Operation::Publish))
        })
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
