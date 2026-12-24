//! The same encrypted file holds the last committed inventory and a small
//! intent. It never contains a second copy of an OAuth grant or a proxy.
use super::*;
use crate::auth::local_accounts::store::MemberRules;
use zenith_relay_core::ExecutionFence;

#[derive(Serialize, Deserialize)]
pub(in crate::auth::local_accounts) struct Pending {
    pub(in crate::auth::local_accounts) ticket: Uuid,
    model_revision: Uuid,
    edits: Vec<Edit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    routes: Option<Vec<AccountRouteGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disposal: Option<Disposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<ModelOrder>,
    // The fences survive cancellation of the HTTP future. At startup there
    // are no listeners or background jobs until recovery has completed.
    #[serde(skip)]
    fences: Vec<ExecutionFence>,
    // Only a live, successfully fenced edit may leave unrelated routes open.
    // A recovered intent without its in-process fences remains closed.
    #[serde(skip)]
    fenced_accounts: Option<BTreeSet<Uuid>>,
}

#[derive(Serialize, Deserialize)]
struct Edit {
    id: Uuid,
    binding: Uuid,
    previous: Uuid,
    previous_rules: Uuid,
    revision: Uuid,
    enabled: bool,
    in_pool: bool,
    rules: MemberRules,
}

impl Pending {
    pub(in crate::auth::local_accounts::pool) fn blocks(&self, id: Uuid) -> bool {
        self.fenced_accounts
            .as_ref()
            .is_none_or(|ids| ids.contains(&id))
    }

    pub(super) fn prepare(
        workspace: &Workspace,
        store: &mut Store,
        ticket: Uuid,
        change: &Change,
    ) -> http::ResponseResult<()> {
        if store.pending.is_some() || ticket.is_nil() {
            return Err(busy().into());
        }
        let targets = if change.disposal.is_some() || change.catalog.is_some() {
            &[][..]
        } else {
            change.ids.as_slice()
        };
        let mut edits = Vec::with_capacity(targets.len());
        for &id in targets {
            let before = &store.active_account(id).ok_or_else(changed)?.operating;
            let after = &change
                .accounts
                .iter()
                .find(|row| row.id == id)
                .ok_or_else(changed)?
                .operating;
            if before.binding != after.binding {
                return Err(changed().into());
            }
            edits.push(Edit {
                id,
                binding: before.binding,
                previous: before.revision,
                previous_rules: before.member_rules.revision,
                revision: after.revision,
                enabled: after.enabled,
                in_pool: after.in_pool,
                rules: after.member_rules.clone(),
            });
        }
        let live = workspace.pool.live.lock().map_err(|_| storage_error())?;
        let fences = live.fence_edit(&change.ids);
        drop(live);
        store
            .stage_edit(Self {
                ticket,
                model_revision: store.model_order.revision,
                edits,
                routes: change.routes.clone(),
                disposal: change.disposal,
                order: change.catalog.as_ref().map(|edit| edit.order.clone()),
                fences,
                fenced_accounts: Some(change.ids.iter().copied().collect()),
            })
            .map_err(|_| storage_error().into())
    }

    fn project(&self, store: &Store) -> http::ResponseResult<Change> {
        if self.edits.is_empty() {
            return Err(changed().into());
        }
        let mut accounts = store.accounts.clone();
        let mut ids = Vec::with_capacity(self.edits.len());
        for edit in &self.edits {
            let row = find(
                &mut accounts,
                &Target {
                    id: edit.id,
                    revision: edit.previous,
                },
            )?;
            let op = &mut row.operating;
            if op.binding != edit.binding || op.member_rules.revision != edit.previous_rules {
                return Err(changed().into());
            }
            op.revision = edit.revision;
            op.enabled = edit.enabled;
            op.in_pool = edit.in_pool;
            op.member_rules = edit.rules.clone();
            ids.push(edit.id);
        }
        Ok(Change::new(store, accounts, ids, self.routes.clone()))
    }
}

pub(super) fn finish(
    workspace: &Arc<Workspace>,
    ticket: Uuid,
    applied: bool,
) -> http::ResponseResult<()> {
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    if store.pending_ticket() != Some(ticket) {
        return Err(changed().into());
    }
    let intent = store.pending.take().ok_or_else(changed)?;
    let result = if !applied {
        store
            .save(&store.accounts)
            .map_err(|_| storage_error().into())
    } else if intent.model_revision != store.model_order.revision {
        Err(changed().into())
    } else if let Some(order) = &intent.order {
        store
            .save_model_order(order.clone())
            .map(|()| {
                workspace.pool.update_model_access(&store.model_order);
                // An older graph's pending lease holds its own key scope.
                // Revoke affected grants there as well as on the current key.
                for fence in &intent.fences {
                    fence.revoke_pending();
                }
            })
            .map_err(|_| storage_error().into())
    } else if let Some(disposal) = intent.disposal {
        crate::auth::local_accounts::dispose(
            workspace,
            &mut store,
            disposal.id,
            disposal.action,
            disposal.at_ms,
        )
    } else {
        intent.project(&store).and_then(|change| {
            workspace.pool.commit_inventory(
                &mut store,
                change.accounts,
                &change.ids,
                false,
                change.routes,
                None,
            )
        })
    };
    if let Err(error) = result {
        store.pending = Some(intent);
        return Err(error);
    }
    drop(intent);
    if applied {
        reconcile_refresh(workspace, &store);
    }
    Ok(())
}

/// Caller owns the workspace edit mutex or is starting the exclusive store.
/// A missing receipt on a different / restored database is *not* a rollback.
pub(in crate::auth::local_accounts) async fn recover(
    workspace: &Arc<Workspace>,
    db: &sqlx::PgPool,
    origin: &str,
) -> http::ResponseResult<bool> {
    let (inventory, ticket) = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        (store.inventory_id(), store.pending_ticket())
    };
    let result: Option<String> =
        sqlx::query_scalar("SELECT relay_hosted.recover_account_edit($1,$2,$3)")
            .bind(origin)
            .bind(inventory)
            .bind(ticket.unwrap_or_else(Uuid::nil))
            .fetch_one(db)
            .await
            .map_err(|_| storage_error())?;
    match (ticket, result.as_deref()) {
        (Some(ticket), Some(state @ ("applied" | "rejected"))) => {
            let applied = state == "applied";
            finish(workspace, ticket, applied)?;
            Ok(applied)
        }
        (None, Some("empty")) => Ok(false),
        _ => Err(storage_error().into()),
    }
}
