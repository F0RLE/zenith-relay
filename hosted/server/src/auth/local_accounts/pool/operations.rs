//! One owner command has one decision, even when the HTTP response is lost.
//! Only a keyed digest and opaque identifiers cross the inventory boundary.
use super::*;
use crate::auth::local_accounts::{disposition_error, store::Disposition};
use ring::hmac;
use serde::Serialize;

mod journal;
#[cfg(test)]
mod recovery_tests;
pub(in crate::auth::local_accounts) use journal::{Pending, recover};

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Disposal {
    id: Uuid,
    action: Disposition,
    at_ms: u64,
}

pub(in crate::auth::local_accounts) struct Change {
    pub(in crate::auth::local_accounts) accounts: Vec<Account>,
    pub(in crate::auth::local_accounts) ids: Vec<Uuid>,
    pub(in crate::auth::local_accounts) routes: Option<Vec<AccountRouteGroup>>,
    disposal: Option<Disposal>,
    pub(super) catalog: Option<CatalogEdit>,
    epoch: u64,
}

pub(super) struct CatalogEdit {
    pub(super) order: ModelOrder,
    pub(super) images: Vec<String>,
    pub(super) groups: Option<sale_pricing::Groups>,
}

impl Change {
    pub(in crate::auth::local_accounts) fn new(
        store: &Store,
        accounts: Vec<Account>,
        ids: Vec<Uuid>,
        routes: Option<Vec<AccountRouteGroup>>,
    ) -> Self {
        Self {
            accounts,
            ids,
            routes,
            disposal: None,
            catalog: None,
            epoch: store.inventory_epoch(),
        }
    }

    pub(super) fn catalog(store: &Store, edit: CatalogEdit) -> Self {
        // A private grant never opts a new supplier into a public text offer.
        // Only fence participants whose model access actually changes.
        let before = store.model_order.enabled_models.as_ref();
        let after = edit.order.enabled_models.as_ref();
        let ids = store
            .accounts
            .iter()
            .filter(|row| row.trash.is_none() && row.operating.in_pool)
            .filter(|row| {
                member_rules::models(row).any(|id| {
                    let key = zenith_relay_core::model_id_key(id);
                    before.is_some_and(|set| set.contains(&key))
                        != after.is_some_and(|set| set.contains(&key))
                        || store.model_order.image_prices.get(id) != edit.order.image_prices.get(id)
                })
            })
            .map(|row| row.id)
            .collect();
        let mut change = Self::new(store, Vec::new(), ids, None);
        change.catalog = Some(edit);
        change
    }

    pub(in crate::auth::local_accounts) fn disposition(
        store: &Store,
        id: Uuid,
        action: Disposition,
    ) -> http::ResponseResult<Self> {
        store
            .check_disposition(id, action)
            .map_err(disposition_error)?;
        // All routes leave together. Restore returns a disabled connection,
        // never the earlier admission. Secrets are not copied to the journal.
        let ids: Vec<_> = store.route_ids(id).collect();
        let mut accounts = store.accounts.clone();
        for row in accounts.iter_mut().filter(|row| ids.contains(&row.id)) {
            row.operating.in_pool = false;
        }
        let mut change = Self::new(store, accounts, ids, None);
        change.disposal = Some(Disposal {
            id,
            action,
            at_ms: now_ms(),
        });
        Ok(change)
    }

    // The callback can only read the staged view, never save it or await.
    // Other readers always see the committed inventory under this same lock.
    pub(super) fn preview<T>(
        &mut self,
        workspace: &Workspace,
        read: impl FnOnce(&Store, &[Uuid]) -> http::ResponseResult<T>,
    ) -> http::ResponseResult<T> {
        let mut store = workspace.store.lock().map_err(|_| storage_error())?;
        if store.inventory_epoch() != self.epoch {
            return Err(changed().into());
        }
        if let Some(edit) = &mut self.catalog {
            std::mem::swap(&mut store.model_order, &mut edit.order);
            let result = read(&store, &self.ids);
            std::mem::swap(&mut store.model_order, &mut edit.order);
            return result;
        }
        std::mem::swap(&mut store.accounts, &mut self.accounts);
        if let Some(routes) = &mut self.routes {
            std::mem::swap(&mut store.routes, routes);
        }
        let result = read(&store, &self.ids);
        if let Some(routes) = &mut self.routes {
            std::mem::swap(&mut store.routes, routes);
        }
        std::mem::swap(&mut store.accounts, &mut self.accounts);
        result
    }

    fn stage(&mut self, workspace: &Workspace, ticket: Uuid) -> http::ResponseResult<()> {
        let mut store = workspace.store.lock().map_err(|_| storage_error())?;
        if store.inventory_epoch() != self.epoch {
            return Err(changed().into());
        }
        if let Some(routes) = &self.routes {
            automations::retarget(&store, &self.accounts, routes)?;
        }
        Pending::prepare(workspace, &mut store, ticket, self)?;
        self.epoch = store.inventory_epoch();
        Ok(())
    }
}

impl Live {
    pub(super) fn fence_edit(&self, ids: &[Uuid]) -> Vec<zenith_relay_core::ExecutionFence> {
        ids.iter()
            .filter_map(|id| self.bindings.get(id))
            .filter_map(|(credential, _)| {
                self.runtime
                    .fence_candidate_dispatch(&credential.to_string())
            })
            .collect()
    }
}

impl Workspace {
    // Reuse the normal scheduler for newly enabled or newly admitted members.
    // Its temporary slots must not be visible to the live token authority.
    pub(super) fn preview_members(
        &self,
        store: &Store,
        ids: &[Uuid],
    ) -> http::ResponseResult<MemberStatuses> {
        let candidates = projected_candidates(
            store.accounts.iter().filter(|row| ids.contains(&row.id)),
            store.auth,
        );
        if candidates.is_empty() {
            return Ok(MemberStatuses::new());
        }
        let auth =
            Authorization::new(self.store.clone(), store.auth).map_err(|_| storage_error())?;
        let pool = &self.pool;
        let catalog = LiveCatalog {
            order: &store.model_order,
            reference: &pool.model_reference,
            routes: &store.routes,
        };
        let (draft, _slots) = PreparedLive::build(
            &auth,
            &pool.key,
            candidates,
            None,
            &pool.usage,
            catalog,
            pool.supply.is_some(),
        )
        .map_err(|_| storage_error())?;
        let live = draft.publish(&pool.refresh, &store.model_order);
        resources::publish(&live.runtime, store);
        Ok(Pool::collect_members(
            live.runtime.candidate_runtime_statuses(),
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::auth::local_accounts) struct Membership {
    operation_id: Option<Uuid>,
    accounts: Vec<Member>,
    in_pool: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Member {
    id: Uuid,
    revision: Uuid,
    rules_revision: Option<Uuid>,
}

pub(in crate::auth::local_accounts) struct Identity {
    operation: Uuid,
    inventory: Uuid,
    fingerprint: hmac::Tag,
}

impl Identity {
    pub(in crate::auth::local_accounts) fn new(
        store: &Store,
        operation: Option<Uuid>,
        command: impl Serialize,
    ) -> http::ResponseResult<Self> {
        let operation = operation.unwrap_or_else(Uuid::new_v4);
        if operation.is_nil() {
            return Err(invalid().into());
        }
        let inventory = store.inventory_id();
        let mut mac = hmac::Context::with_key(&store.supply_key());
        mac.update(b"relay-owner-inventory-v1\0");
        mac.update(inventory.as_bytes());
        mac.update(&serde_json::to_vec(&command).map_err(|_| storage_error())?);
        Ok(Self {
            operation,
            inventory,
            fingerprint: mac.sign(),
        })
    }

    async fn reserve(&self, s: &App, tag: &hmac::Tag) -> http::ResponseResult<Reservation> {
        let result: Option<(String, Uuid)> = sqlx::query_as(
            "SELECT outcome, ticket FROM relay_hosted.reserve_account_edit($1,$2,$3,$4,$5)",
        )
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(self.inventory)
        .bind(self.operation)
        .bind(self.fingerprint.as_ref())
        .fetch_optional(&s.pool)
        .await
        .map_err(|_| storage_error())?;
        let (state, ticket) = result.ok_or_else(changed)?;
        match state.as_str() {
            "new" => Ok(Reservation::New(ticket)),
            "applied" => Ok(Reservation::Applied(ticket)),
            "conflict" => Err(http::error(
                StatusCode::CONFLICT,
                "local_account_operation_conflict",
                "This operation ID belongs to a different change.",
            )
            .into()),
            "pending" => Err(busy().into()),
            _ => Err(changed().into()),
        }
    }
}

enum Reservation {
    New(Uuid),
    Applied(Uuid),
}

impl Membership {
    fn identify(&mut self, store: &Store) -> http::ResponseResult<Identity> {
        self.accounts.sort_unstable_by_key(|row| row.id);
        if !(1..=MAX_BATCH).contains(&self.accounts.len())
            || self
                .accounts
                .windows(2)
                .any(|rows| rows[0].id == rows[1].id)
            || self.accounts.iter().any(|row| {
                row.id.is_nil()
                    || row.revision.is_nil()
                    || row.rules_revision.is_some_and(|id| id.is_nil())
                    || self.operation_id.is_some() && row.rules_revision.is_none()
            })
        {
            return Err(invalid().into());
        }
        Identity::new(
            store,
            self.operation_id,
            ("membership", self.in_pool, &self.accounts),
        )
    }

    fn prepare(self, store: &Store) -> http::ResponseResult<Change> {
        for member in &self.accounts {
            if let Some(expected) = member.rules_revision
                && store
                    .active_account(member.id)
                    .is_none_or(|row| row.operating.member_rules.revision != expected)
            {
                return Err(changed().into());
            }
        }
        let accounts = self
            .accounts
            .into_iter()
            .map(|row| Target {
                id: row.id,
                revision: row.revision,
            })
            .collect();
        prepare_membership(
            store,
            MembershipChange {
                accounts,
                in_pool: self.in_pool,
            },
        )
    }
}

pub(in crate::auth::local_accounts) async fn membership(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(mut input): http::JsonInput<Membership>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    let identity = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        input.identify(&store)?
    };
    execute(&s, &workspace, &tag, identity, |store| input.prepare(store)).await
}

pub(in crate::auth::local_accounts) async fn execute(
    s: &App,
    workspace: &Arc<Workspace>,
    tag: &hmac::Tag,
    identity: Identity,
    prepare: impl FnOnce(&Store) -> http::ResponseResult<Change> + Send + 'static,
) -> http::ResponseResult {
    execute_ticket(s, workspace, tag, identity, prepare).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// Bind the revision to the server's random ticket, never a client-supplied
// UUID. A replay can recover its own revision but not a later writer's.
fn catalog_revision(store: &Store, ticket: Uuid) -> Uuid {
    supply::opaque_id(&store.supply_key(), "catalog-edit", &ticket.to_string())
}

pub(super) async fn edit_catalog(
    s: &App,
    workspace: &Arc<Workspace>,
    tag: &hmac::Tag,
    identity: Identity,
    prepare: impl FnOnce(&Store) -> http::ResponseResult<CatalogEdit> + Send + 'static,
) -> http::ResponseResult<Uuid> {
    let ticket = execute_ticket(s, workspace, tag, identity, move |store| {
        Ok(Change::catalog(store, prepare(store)?))
    })
    .await?;
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    Ok(catalog_revision(&store, ticket))
}

async fn execute_ticket(
    s: &App,
    workspace: &Arc<Workspace>,
    tag: &hmac::Tag,
    identity: Identity,
    prepare: impl FnOnce(&Store) -> http::ResponseResult<Change> + Send + 'static,
) -> http::ResponseResult<Uuid> {
    // A dropped HTTP connection must not abandon a prepared edit while the
    // controller is still running. Process loss uses the same durable ticket.
    let s = s.clone();
    let workspace = workspace.clone();
    let tag = *tag;
    tokio::spawn(async move { run(&s, &workspace, &tag, identity, prepare).await })
        .await
        .map_err(|_| storage_error())?
}

async fn run(
    s: &App,
    workspace: &Arc<Workspace>,
    tag: &hmac::Tag,
    identity: Identity,
    prepare: impl FnOnce(&Store) -> http::ResponseResult<Change>,
) -> http::ResponseResult<Uuid> {
    let _writer = workspace.pool.edits.lock().await;
    let mut publishing = match &workspace.pool.supply {
        Some(bridge) => Some(bridge.publishing.lock().await),
        None => None,
    };
    recover(workspace, &s.pool, &s.origin).await?;
    let ticket = match identity.reserve(s, tag).await? {
        Reservation::New(ticket) => ticket,
        Reservation::Applied(ticket) => return Ok(ticket),
    };
    let result: http::ResponseResult<()> = async {
        let mut change = {
            let store = workspace.store.lock().map_err(|_| storage_error())?;
            let mut change = prepare(&store)?;
            if let Some(edit) = &mut change.catalog {
                edit.order.revision = catalog_revision(&store, ticket);
            }
            change
        };
        let _accounts = change
            .ids
            .iter()
            .map(|id| workspace.pool.auth.host.try_lock_account(*id))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(busy)?;
        let batch = if publishing.is_some() {
            Some(supply::Batch::stage(s, workspace, tag, ticket, &mut change).await?)
        } else {
            None
        };
        change.stage(workspace, ticket)?;
        let mut tx = s.pool.begin().await.map_err(|_| storage_error())?;
        decide(&mut tx, &s.origin, tag.as_ref(), identity.inventory, ticket).await?;
        if let Some(batch) = batch {
            batch
                .publish(&mut tx, s, workspace, tag, ticket, &mut change)
                .await?;
        }
        tx.commit().await.map_err(|_| storage_error())?;
        journal::finish(workspace, ticket, true)
    }
    .await;
    if let Err(error) = result {
        // Resolve an ambiguous commit using its durable receipt, not the
        // transport error. Never compensate by restoring an older file.
        if !recover(workspace, &s.pool, &s.origin).await? {
            return Err(error);
        }
    }
    if let Some(lock) = &mut publishing {
        **lock = None;
    }
    drop(publishing);
    // The edit is durable. Failed lease renewal keeps affected routes fenced
    // until the next heartbeat, and cannot turn this into a second mutation.
    let _ = supply::renew(workspace).await;
    Ok(ticket)
}

async fn decide(
    db: &mut sqlx::PgConnection,
    origin: &str,
    tag: &[u8],
    inventory: Uuid,
    ticket: Uuid,
) -> http::ResponseResult<()> {
    let locked: bool = sqlx::query_scalar("SELECT relay_hosted.commit_account_edit($1,$2,$3,$4)")
        .bind(origin)
        .bind(tag)
        .bind(inventory)
        .bind(ticket)
        .fetch_one(db)
        .await
        .map_err(|_| storage_error())?;
    if !locked {
        return Err(changed().into());
    }
    Ok(())
}

pub(in crate::auth::local_accounts) async fn status(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, false).await?;
    let inventory = workspace
        .store
        .lock()
        .map_err(|_| storage_error())?
        .inventory_id();
    let (mut state, ticket): (String, Uuid) =
        sqlx::query_as("SELECT outcome, ticket FROM relay_hosted.read_account_edit($1,$2,$3,$4)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(inventory)
            .bind(id)
            .fetch_optional(&s.pool)
            .await
            .map_err(|_| storage_error())?
            .ok_or_else(not_found)?;
    // A committed SQL decision is not yet an acknowledgement from the runtime.
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    if store.pending_ticket() == Some(ticket) {
        state = "pending".into();
    }
    let mut reply = serde_json::json!({
        "operation_id": id, "status": state,
    });
    if state == "applied" && store.model_order.revision == catalog_revision(&store, ticket) {
        reply["model_revision"] = serde_json::json!(store.model_order.revision);
    }
    Ok(http::success(reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::local_accounts::store::fixture_store;
    use serde_json::json;

    #[test]
    fn rules_identity_matches_the_normalized_edit() {
        let root = tempfile::tempdir().unwrap();
        let store = fixture_store(root.path());
        let id = Uuid::new_v4();
        let mut body = json!({
            "revision": Uuid::new_v4(), "rules_revision": Uuid::new_v4(),
            "operation_id": Uuid::new_v4(), "draining": false,
            "changes": [{"model": "B", "allowed": true}, {"model": " a ", "allowed": false}],
            "purchase_cost_micro_usd": 0
        });
        let identify = |input: &serde_json::Value| -> http::ResponseResult<Vec<u8>> {
            let mut update: member_rules::Update = serde_json::from_value(input.clone()).unwrap();
            update.normalize()?;
            let key = Identity::new(&store, update.operation_id, ("rules", id, &update))?;
            Ok(key.fingerprint.as_ref().to_vec())
        };
        let original = identify(&body).unwrap();
        body["changes"] = json!([{"model":"a","allowed":false}, {"model":"b","allowed":true}]);
        body["purchase_cost_micro_usd"] = json!(null);
        assert_eq!(identify(&body).unwrap(), original);
        body["changes"][0]["allowed"] = json!(true);
        assert_ne!(identify(&body).unwrap(), original);
        for invalid in ["B ", "\na"] {
            body["changes"][0]["model"] = json!(invalid);
            assert!(identify(&body).is_err());
        }
    }

    #[test]
    fn membership_identity_is_order_independent_but_binds_scope_and_revisions() {
        let root = tempfile::tempdir().unwrap();
        let store = fixture_store(root.path());
        let other = fixture_store(&root.path().join("other"));
        let member = || {
            json!({
                "id": Uuid::new_v4(), "revision": Uuid::new_v4(), "rules_revision": Uuid::new_v4()
            })
        };
        let mut body = json!({
            "operation_id": Uuid::new_v4(), "accounts": [member(), member()], "in_pool": true
        });
        let identify = |value: &serde_json::Value, store: &Store| {
            serde_json::from_value::<Membership>(value.clone())
                .unwrap()
                .identify(store)
                .map(|id| id.fingerprint.as_ref().to_vec())
        };
        let original = identify(&body, &store).unwrap();
        body["accounts"].as_array_mut().unwrap().reverse();
        assert_eq!(identify(&body, &store).unwrap(), original);
        assert_ne!(identify(&body, &other).unwrap(), original);
        for field in ["revision", "rules_revision", "id"] {
            let mut changed = body.clone();
            changed["accounts"][0][field] = json!(Uuid::new_v4());
            assert_ne!(identify(&changed, &store).unwrap(), original);
        }
        body["in_pool"] = json!(false);
        assert_ne!(identify(&body, &store).unwrap(), original);
        let mut duplicate = body.clone();
        duplicate["accounts"][1] = body["accounts"][0].clone();
        assert!(identify(&duplicate, &store).is_err());
        body["accounts"][0]["rules_revision"] = serde_json::Value::Null;
        assert!(identify(&body, &store).is_err());
        body.as_object_mut().unwrap().remove("operation_id");
        assert!(identify(&body, &store).is_ok());
    }
}
