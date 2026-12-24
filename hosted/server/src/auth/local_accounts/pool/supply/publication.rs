//! The first quote sets the customer tariff, not the roster. The vault stages
//! idempotent, non-serving secrets; only the final transaction admits routes.
use super::*;
use crate::vault::ImportRoute;
use std::collections::BTreeMap;

mod batch;
pub(in crate::auth::local_accounts::pool) use batch::Batch;

#[derive(Deserialize)]
struct Published {
    model: String,
    revision: i64,
    tariff: i64,
    sources: BTreeSet<Uuid>,
}

#[derive(Clone, Copy)]
struct Source<'a> {
    model: &'a str,
    access: i64,
    item: Uuid,
    quote: &'a Proposal,
}

pub(super) fn full() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "account_supply_full",
        "Model route limit reached.",
    )
}

impl Bridge {
    async fn register<'e>(
        &self,
        db: impl sqlx::PgExecutor<'e>,
        tag: &hmac::Tag,
        source: Source<'_>,
    ) -> http::ResponseResult<()> {
        let Source {
            model,
            access,
            item,
            quote,
        } = source;
        let registered: bool = sqlx::query_scalar(
            "SELECT relay_hosted.register_local_account_source($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(&self.origin)
        .bind(tag.as_ref())
        .bind(quote.source)
        .bind(model)
        .bind(&self.endpoint)
        .bind(item)
        .bind(access)
        .fetch_one(db)
        .await
        .map_err(|_| storage_error())?;
        if !registered {
            return Err(changed().into());
        }
        Ok(())
    }

    async fn stage_source(
        &self,
        s: &App,
        workspace: &Workspace,
        tag: &hmac::Tag,
        key: &hmac::Key,
        source: Source<'_>,
    ) -> http::ResponseResult<()> {
        self.register(&s.pool, tag, source).await?;
        if self.server_signer.is_none() {
            let quote = source.quote;
            let vault = workspace.proxy_vault.as_ref().ok_or_else(not_found)?;
            let operation = opaque_id(key, "provision", &quote.source.to_string());
            let token = account_dispatch::credential(key, quote.source);
            vault
                .provision_api(
                    operation,
                    quote.source,
                    token.as_bytes(),
                    ImportRoute::Direct,
                )
                .await
                .map_err(|_| storage_error())?;
        }
        Ok(())
    }

    async fn activate_one(
        &self,
        db: &mut sqlx::PgConnection,
        tag: &hmac::Tag,
        source: Source<'_>,
    ) -> http::ResponseResult<String> {
        let Source {
            model,
            access,
            item,
            quote,
        } = source;
        let initial = quote.model_terms.as_ref().unwrap_or(&quote.terms);
        sqlx::query_scalar(
            "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(&self.origin)
        .bind(tag.as_ref())
        .bind(item)
        .bind(quote.source)
        .bind(model)
        .bind(&self.endpoint)
        .bind(if access == 0 { initial } else { &quote.terms })
        .bind(access)
        .fetch_one(db)
        .await
        .map_err(|_| storage_error().into())
    }

    fn plan(
        &self,
        workspace: &Workspace,
        input: &Activation,
        group: &str,
    ) -> http::ResponseResult<(Vec<(Uuid, Proposal)>, hmac::Key)> {
        let peers = input.peers.as_deref().unwrap_or_default();
        if peers.len() >= 128 {
            return Err(full().into());
        }
        let mut expected = BTreeMap::from([(input.account, input.expected_revision)]);
        for peer in peers {
            if expected
                .insert(peer.account, peer.expected_revision)
                .is_some()
            {
                return Err(invalid().into());
            }
        }
        let pricing = workspace
            .pool
            .model_reference
            .pricing
            .as_ref()
            .map(PricingCatalogLoader::snapshot);
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        let runtime = workspace.pool.member_statuses();
        let model = &input.model;
        let model_key = model_id_key(model);
        let now = now_ms();
        let mut rows = BTreeMap::new();
        if store.pending.is_some() {
            return Err(changed().into());
        }
        for row in &store.accounts {
            if input.peers.is_none() && row.id != input.account {
                continue;
            }
            if !Self::supports(row, model)
                || !sale_pricing::available(&store, row, &model_key, &runtime, now)
            {
                continue;
            }
            let Some(quote) = self.proposal(&store, row, model, group, pricing.as_deref()) else {
                continue;
            };
            if expected.remove(&row.id) != Some(quote.revision) {
                return Err(changed().into());
            }
            rows.insert(row.id, quote);
        }
        if !expected.is_empty() {
            return Err(unavailable().into());
        }
        let first = rows.remove(&input.account).ok_or_else(changed)?;
        let price = first.model_terms.as_ref().unwrap_or(&first.terms);
        if rows
            .values()
            .any(|q| q.model_terms.as_ref().unwrap_or(&q.terms) != price)
        {
            return Err(changed().into());
        }
        let key = store.supply_key();
        let mut plan = Vec::with_capacity(1 + rows.len());
        plan.push((input.operation_id, first));
        for quote in rows.into_values() {
            let item = opaque_id(
                &key,
                "peer",
                &format!("{}\0{}", input.operation_id, quote.source),
            );
            plan.push((item, quote));
        }
        Ok((plan, key))
    }
}

pub(super) async fn apply(
    s: &App,
    workspace: &Workspace,
    headers: &HeaderMap,
    tag: &hmac::Tag,
    input: &Activation,
) -> http::ResponseResult {
    let bridge = workspace.pool.supply.as_ref().ok_or_else(not_found)?;
    let access = input
        .expected_access
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= 0 && n.to_string() == input.expected_access)
        .ok_or_else(invalid)?;
    if input.included_capacity == input.use_price.is_some()
        || input.operation_id.is_nil()
        || !is_hosted_model_id(&input.model)
        || input.peers.is_some() && (access != 0 || !input.included_capacity)
    {
        return Err(invalid().into());
    }
    let groups = sale_pricing::groups(s, headers).await?;
    let model_key = model_id_key(&input.model);
    let (plan, key) = bridge.plan(
        workspace,
        input,
        groups.get(&model_key).ok_or_else(changed)?,
    )?;
    let proposal = &plan[0].1;
    let receipt =
        json!({"source":proposal.source,"operation_id":input.operation_id,"members":plan.len()});
    if let Some(update) = &input.use_price {
        let revision = update.revision.parse::<i64>().map_err(|_| invalid())?;
        let result: String = if let Some(timing) = &update.timing {
            let (time, notify) = timing.values();
            sqlx::query_scalar(
                "SELECT relay_hosted.choose_catalog_price($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'supplier_use')",
            ).bind(&s.origin).bind(tag.as_ref()).bind(update.item).bind(input.operation_id)
                .bind(revision).bind(&proposal.terms).bind(proposal.source).bind(&input.model)
                .bind(time).bind(notify).fetch_one(&s.pool).await
        } else {
            sqlx::query_scalar(
                "SELECT relay_hosted.use_local_account_price($1,$2,$3,$4,$5,$6,$7,$8)",
            ).bind(&s.origin).bind(tag.as_ref()).bind(update.item).bind(proposal.source)
                .bind(&input.model).bind(revision).bind(input.operation_id).bind(&proposal.terms)
                .fetch_one(&s.pool).await
        }.map_err(|_| storage_error())?;
        if result == "past" {
            return Err(http::error(
                StatusCode::CONFLICT,
                "price_time_past",
                "Choose a future time.",
            )
            .into());
        }
        if result != "applied" {
            return Err(changed().into());
        }
        return Ok(http::success(receipt));
    }
    for (item, quote) in &plan {
        bridge
            .stage_source(
                s,
                workspace,
                tag,
                &key,
                Source {
                    model: &input.model,
                    access,
                    item: *item,
                    quote,
                },
            )
            .await?;
    }
    let mut catalog = bridge.publishing.lock().await;
    *catalog = None;
    bridge.sync_catalog(workspace, &mut catalog).await?;
    let groups = sale_pricing::groups(s, headers).await?;
    if bridge
        .plan(
            workspace,
            input,
            groups.get(&model_key).ok_or_else(changed)?,
        )?
        .0
        != plan
    {
        return Err(changed().into());
    }
    for (_, quote) in &plan {
        match bound_route(workspace, quote.source, &input.model) {
            Some(BoundRoute::Ready(_)) => (),
            _ => return Err(unavailable().into()),
        }
    }
    let mut tx = s.pool.begin().await.map_err(|_| storage_error())?;
    roster::publish(bridge, workspace, &mut *tx).await?;
    let initial = proposal.model_terms.as_ref().unwrap_or(&proposal.terms);
    let outcome: String = if input.peers.is_some() {
        let items = plan.iter().enumerate().map(|(index, (item, quote))| json!({
            "item": item, "source": quote.source, "terms": if index == 0 { initial } else { &quote.terms },
        })).collect::<Vec<_>>();
        sqlx::query_scalar("SELECT relay_hosted.activate_local_account_pool($1,$2,$3,$4,$5)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(&input.model)
            .bind(&bridge.endpoint)
            .bind(sqlx::types::Json(items))
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| storage_error())?
    } else {
        bridge
            .activate_one(
                &mut tx,
                tag,
                Source {
                    model: &input.model,
                    access,
                    item: input.operation_id,
                    quote: proposal,
                },
            )
            .await?
    };
    check_outcome(&outcome)?;
    tx.commit().await.map_err(|_| storage_error())?;
    Ok(http::success(receipt))
}

fn check_outcome(outcome: &str) -> http::ResponseResult<()> {
    match outcome {
        "applied" => (),
        "inactive" => return Err(unavailable().into()),
        "capacity" => return Err(full().into()),
        "invalid_price" => {
            return Err(http::error(
                StatusCode::CONFLICT,
                "account_price_invalid",
                "Invalid account tariff.",
            )
            .into());
        }
        _ => return Err(changed().into()),
    }
    Ok(())
}
