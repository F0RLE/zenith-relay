//! One authenticated inventory edit can affect several already-listed models.
//! Stage private vault material separately, but never commit a single binding
//! or a ready lease before the whole batch has a decision.
use super::*;
use crate::auth::local_accounts::pool::{Change, MemberStatuses, catalog};
use sqlx::PgConnection;

#[derive(PartialEq)]
struct Binding {
    item: Uuid,
    model: String,
    access: i64,
    tariff: i64,
    quote: Proposal,
}

impl Binding {
    fn source(&self) -> Source<'_> {
        Source {
            item: self.item,
            access: self.access,
            model: &self.model,
            quote: &self.quote,
        }
    }
}

pub(in crate::auth::local_accounts::pool) struct Batch {
    bindings: Vec<Binding>,
    images: Vec<(String, u64)>,
    groups: sale_pricing::Groups,
    catalog: Value,
}

async fn publications(
    db: &mut PgConnection,
    s: &App,
    tag: &hmac::Tag,
    lock_models: &[&str],
) -> http::ResponseResult<Vec<Published>> {
    let mut published = sqlx::query_scalar::<_, Option<sqlx::types::Json<Vec<Published>>>>(
        "SELECT relay_hosted.account_edit_publications($1,$2,$3)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(lock_models)
    .fetch_one(db)
    .await
    .map_err(|_| storage_error())?
    .ok_or_else(changed)?
    .0;
    published.sort_unstable_by(|a, b| a.model.cmp(&b.model));
    Ok(published)
}

fn bindings(
    workspace: &Workspace,
    store: &Store,
    ids: &[Uuid],
    ticket: Uuid,
    published: &[Published],
    groups: &sale_pricing::Groups,
    runtime: &MemberStatuses,
) -> http::ResponseResult<Vec<Binding>> {
    let bridge = workspace.pool.supply.as_ref().ok_or_else(not_found)?;
    let key = store.supply_key();
    let pricing = workspace
        .pool
        .model_reference
        .pricing
        .as_ref()
        .map(PricingCatalogLoader::snapshot);
    let now = now_ms();
    let mut result = Vec::new();
    for model in published {
        let name = &model.model;
        let model_key = model_id_key(name);
        for row in store.accounts.iter().filter(|row| ids.contains(&row.id)) {
            if !Bridge::supports(row, name)
                || model.sources.contains(&bridge.source(&key, row, name))
                || !sale_pricing::can_bind(store, row, &model_key, runtime, now)
            {
                continue;
            }
            let group = groups.get(&model_key).ok_or_else(changed)?;
            let Some(quote) = bridge.proposal(store, row, name, group, pricing.as_deref()) else {
                continue;
            };
            if result.len() == 128 {
                return Err(full().into());
            }
            result.push(Binding {
                item: opaque_id(&key, "join", &format!("{ticket}\0{}", quote.source)),
                model: name.clone(),
                access: model.revision,
                tariff: model.tariff,
                quote,
            });
        }
    }
    Ok(result)
}

impl Batch {
    pub(in crate::auth::local_accounts::pool) async fn stage(
        s: &App,
        workspace: &Workspace,
        tag: &hmac::Tag,
        ticket: Uuid,
        change: &mut Change,
    ) -> http::ResponseResult<Self> {
        let bridge = workspace.pool.supply.as_ref().ok_or_else(not_found)?;
        let catalog = change.preview(workspace, |store, _| {
            Ok(catalog::project(&workspace.pool, store))
        })?;
        let published = {
            let mut db = s.pool.acquire().await.map_err(|_| storage_error())?;
            publications(&mut db, s, tag, &[]).await?
        };
        let groups = sale_pricing::projected_groups(&s.pool, s, tag, &catalog).await?;
        let mut images = Vec::new();
        if let Some(edit) = &change.catalog {
            if edit
                .groups
                .as_ref()
                .is_some_and(|expected| expected != &groups)
            {
                return Err(changed().into());
            }
            for model in &edit.images {
                let price = *edit.order.image_prices.get(model).ok_or_else(changed)?;
                images.push((model.clone(), price));
            }
        }
        let enroll = change.catalog.is_none();
        let (bindings, key) = change.preview(workspace, |store, ids| {
            if !enroll {
                return Ok((Vec::new(), store.supply_key()));
            }
            let runtime = workspace.preview_members(store, ids)?;
            Ok((
                bindings(workspace, store, ids, ticket, &published, &groups, &runtime)?,
                store.supply_key(),
            ))
        })?;
        // Only localhost needs a registered, non-serving source before the
        // separate vault can provision a static slot.
        if !bridge.is_server() {
            for (model, price) in &images {
                images::stage(&s.pool, workspace, tag, model, *price).await?;
            }
            for entry in &bindings {
                bridge
                    .stage_source(s, workspace, tag, &key, entry.source())
                    .await?;
            }
        }
        Ok(Self {
            bindings,
            images,
            groups,
            catalog,
        })
    }

    pub(in crate::auth::local_accounts::pool) async fn publish(
        &self,
        db: &mut PgConnection,
        s: &App,
        workspace: &Workspace,
        tag: &hmac::Tag,
        ticket: Uuid,
        change: &mut Change,
    ) -> http::ResponseResult<()> {
        let bridge = workspace.pool.supply.as_ref().ok_or_else(not_found)?;
        let models: Vec<_> = self.bindings.iter().map(|b| b.model.as_str()).collect();
        let published = publications(db, s, tag, &models).await?;
        let groups = sale_pricing::projected_groups(&mut *db, s, tag, &self.catalog).await?;
        if groups != self.groups {
            return Err(changed().into());
        }
        let enroll = change.catalog.is_none();
        let (members, images) = change.preview(workspace, |store, ids| {
            if enroll {
                let runtime = workspace.preview_members(store, ids)?;
                if bindings(workspace, store, ids, ticket, &published, &groups, &runtime)?
                    != self.bindings
                {
                    return Err(changed().into());
                }
            }
            // The projected policy can authorize enrollment, never readiness.
            // The first post-install heartbeat observes the actual runtime.
            let mut actual = workspace.pool.member_statuses();
            for row in store.accounts.iter().filter(|row| ids.contains(&row.id)) {
                actual.remove(&zenith_relay_core::scheduler::account_member_key(
                    &row.operating.binding.to_string(),
                ));
            }
            Ok((
                roster::snapshot(bridge, store, &actual)?,
                images::snapshot(bridge, store, &actual),
            ))
        })?;
        if bridge.is_server() {
            for entry in &self.bindings {
                bridge.register(&mut *db, tag, entry.source()).await?;
            }
        }
        roster::write(bridge, &members, &mut *db).await?;
        for entry in &self.bindings {
            let outcome = bridge.activate_one(db, tag, entry.source()).await?;
            check_outcome(&outcome)?;
        }
        if !self.bindings.is_empty() {
            // activate_local_account_supply initializes the lease to ready.
            roster::write(bridge, &members, &mut *db).await?;
        }
        if bridge.is_server() {
            for (model, price) in &self.images {
                images::stage(&mut *db, workspace, tag, model, *price).await?;
            }
        }
        images::write(bridge, images, db).await
    }
}
