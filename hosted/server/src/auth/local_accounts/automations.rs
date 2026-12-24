use super::{
    App, Workspace, authorize, http, invalid, not_found, now_ms, pool, storage_error, store::Store,
};
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use uuid::Uuid;
use zenith_relay_core::automations::{
    AccountSelector, WakeAutomationState, WakeCoordinator, WakeModelPolicy, WakeOutcome, WakeTask,
    WakeTaskSettings, WakeTrigger, prune_automation_accounts,
};

const MAX_RULES: usize = 64;

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Automations {
    pub tasks: Vec<WakeTask>,
    #[serde(serialize_with = "save_wake", deserialize_with = "load_wake")]
    pub wake: WakeCoordinator,
    pub reset_markers: BTreeMap<String, String>,
}

impl Default for Automations {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            wake: WakeCoordinator::new(4096, 256).expect("positive wake bounds"),
            reset_markers: BTreeMap::new(),
        }
    }
}

impl Automations {
    pub(super) fn remove_accounts(&mut self, members: &[Uuid], permanent: bool, now: u64) {
        let member_ids: Vec<_> = members.iter().map(Uuid::to_string).collect();
        let ids: BTreeSet<_> = member_ids.iter().map(String::as_str).collect();
        for id in &ids {
            self.wake.remove_pending_for_account(id, now);
            if permanent {
                self.reset_markers.remove(*id);
            }
        }
        if permanent {
            self.tasks.retain(|task| {
                !matches!(&task.account_selector, AccountSelector::AccountIds(ids) if ids.is_empty())
            });
            prune_automation_accounts(&mut self.tasks, &ids, |task| {
                self.wake.remove_pending_for_task(&task.id, now);
                now.max(task.updated_at_ms.saturating_add(1))
            });
        }
    }
}

fn save_wake<S: serde::Serializer>(
    wake: &WakeCoordinator,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    wake.state().serialize(serializer)
}

fn load_wake<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<WakeCoordinator, D::Error> {
    let state = WakeAutomationState::deserialize(deserializer)?;
    WakeCoordinator::from_state(state).map_err(serde::de::Error::custom)
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    QuotaFull,
    Weekly,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    enabled: bool,
    kind: Kind,
    accounts: Option<Vec<Uuid>>,
    model: Option<String>,
    threshold_basis_points: Option<u16>,
}

impl Settings {
    fn task(self, id: String, created: u64, revision: u64) -> http::ResponseResult<WakeTask> {
        let weekly = matches!(self.kind, Kind::Weekly);
        let model = self.model.filter(|value| !value.trim().is_empty());
        if model.as_deref().map(str::trim).is_some_and(|value| {
            weekly || !zenith_relay_core::is_valid_model_id(value) || value.contains('*')
        }) {
            return Err(invalid().into());
        }
        WakeTaskSettings {
            enabled: self.enabled,
            account_selector: self.accounts.map_or(AccountSelector::AllEligible, |ids| {
                AccountSelector::AccountIds(ids.into_iter().map(|id| id.to_string()).collect())
            }),
            model_policy: model.map_or(
                WakeModelPolicy::LightestSupported,
                WakeModelPolicy::Explicit,
            ),
            trigger: if weekly {
                WakeTrigger::Weekly
            } else {
                WakeTrigger::QuotaFull
            },
            weekly_reset_remaining_basis_points: self.threshold_basis_points,
            jitter_seconds: 0,
            max_attempts_per_cycle: 1,
        }
        .into_task(id, created, revision)
        .map_err(|_| invalid().into())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Event<'a> {
    at_ms: u64,
    outcome: WakeOutcome,
    model: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Rule<'a> {
    id: &'a str,
    revision: u64,
    #[serde(flatten)]
    settings: Settings,
    last_event: Option<Event<'a>>,
}

#[derive(Serialize)]
pub(super) struct EligibleAccount<'a> {
    pub id: Uuid,
    pub name: Cow<'a, str>,
    pub models: Vec<&'a str>,
    pub weekly: bool,
}

#[derive(Serialize)]
struct View<'a> {
    rules: Vec<Rule<'a>>,
    accounts: Vec<EligibleAccount<'a>>,
}

fn view(store: &Store) -> View<'_> {
    let rules = store
        .automations
        .tasks
        .iter()
        .map(|task| {
            let last_event = store
                .automations
                .wake
                .state()
                .history()
                .iter()
                .rev()
                .find(|event| {
                    event.task_id == task.id
                        && event.completed_at_ms >= task.created_at_ms
                        && matches!(
                            event.outcome,
                            WakeOutcome::Confirmed | WakeOutcome::Unconfirmed | WakeOutcome::Failed
                        )
                });
            Rule {
                id: &task.id,
                revision: task.updated_at_ms,
                settings: Settings {
                    kind: if task.trigger == WakeTrigger::Weekly {
                        Kind::Weekly
                    } else {
                        Kind::QuotaFull
                    },
                    enabled: task.enabled,
                    accounts: match &task.account_selector {
                        AccountSelector::AccountIds(ids) => Some(
                            ids.iter()
                                .filter_map(|id| Uuid::parse_str(id).ok())
                                .collect(),
                        ),
                        _ => None,
                    },
                    model: match &task.model_policy {
                        WakeModelPolicy::Explicit(id) => Some(id.clone()),
                        WakeModelPolicy::LightestSupported => None,
                    },
                    threshold_basis_points: task.weekly_reset_remaining_basis_points,
                },
                last_event: last_event.map(|event| Event {
                    at_ms: event.completed_at_ms,
                    outcome: event.outcome,
                    model: event.model_id.as_deref(),
                }),
            }
        })
        .collect();
    View {
        rules,
        accounts: pool::automation_accounts(store),
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/hosted/v1/admin/local-accounts/automations",
            get(read).post(create),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/automations/{id}",
            axum::routing::put(update).delete(remove),
        )
}

async fn read(State(app): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let (workspace, _) = authorize(&app, &headers, false).await?;
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    Ok(http::success(view(&store)))
}

fn validate_targets(store: &Store, task: &WakeTask) -> http::ResponseResult<()> {
    let accounts = pool::automation_accounts(store);
    let supports = |row: &EligibleAccount<'_>| match task.trigger {
        WakeTrigger::Weekly => row.weekly,
        _ => match &task.model_policy {
            WakeModelPolicy::Explicit(model) => {
                row.models.iter().any(|id| id.eq_ignore_ascii_case(model))
            }
            WakeModelPolicy::LightestSupported => !row.models.is_empty(),
        },
    };
    let valid = match &task.account_selector {
        AccountSelector::AllEligible => accounts.iter().any(supports),
        AccountSelector::AccountIds(ids) => ids.iter().all(|id| {
            accounts
                .iter()
                .any(|row| row.id.to_string() == *id && supports(row))
        }),
        AccountSelector::Tags(_) => false,
    };
    if valid {
        Ok(())
    } else {
        Err(http::error(
            StatusCode::CONFLICT,
            "local_automation_targets_changed",
            "Check the selected pool accounts and models.",
        )
        .into())
    }
}

fn edit(
    workspace: &Workspace,
    apply: impl FnOnce(&Store, &mut Automations) -> http::ResponseResult<()>,
) -> http::ResponseResult {
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let mut next = store.automations.clone();
    apply(&store, &mut next)?;
    store.save_automations(next).map_err(|_| storage_error())?;
    pool::automation_changed(workspace, &store);
    Ok(http::success(view(&store)))
}

async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    http::JsonInput(settings): http::JsonInput<Settings>,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&app, &headers, true).await?;
    edit(&workspace, |store, next| {
        if next.tasks.len() >= MAX_RULES {
            return Err(http::error(
                StatusCode::CONFLICT,
                "local_automation_limit",
                "The rule limit is reached.",
            )
            .into());
        }
        let now = now_ms();
        let task = settings.task(Uuid::new_v4().to_string(), now, now)?;
        validate_targets(store, &task)?;
        next.tasks.push(task);
        Ok(())
    })
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Update {
    Edit { revision: u64, settings: Settings },
    Enable { revision: u64, enabled: bool },
}

fn index(tasks: &[WakeTask], id: &str, revision: u64) -> http::ResponseResult<usize> {
    let index = tasks
        .iter()
        .position(|task| task.id == id)
        .ok_or_else(not_found)?;
    if tasks[index].updated_at_ms != revision {
        return Err(http::error(
            StatusCode::CONFLICT,
            "local_automation_changed",
            "The rule changed. Refresh and try again.",
        )
        .into());
    }
    Ok(index)
}

async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(update): http::JsonInput<Update>,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&app, &headers, true).await?;
    edit(&workspace, |store, next| {
        let id = id.to_string();
        let revision = match &update {
            Update::Edit { revision, .. } | Update::Enable { revision, .. } => *revision,
        };
        let idx = index(&next.tasks, &id, revision)?;
        let old = &next.tasks[idx];
        let now = now_ms().max(revision.saturating_add(1));
        let task = match update {
            Update::Edit { settings, .. } => settings.task(id.clone(), old.created_at_ms, now)?,
            Update::Enable { enabled, .. } => WakeTask {
                enabled,
                updated_at_ms: now,
                ..old.clone()
            },
        };
        if task.enabled
            || task.trigger != old.trigger
            || task.account_selector != old.account_selector
            || task.model_policy != old.model_policy
        {
            validate_targets(store, &task)?;
        }
        next.wake.remove_pending_for_task(&id, now);
        next.tasks[idx] = task;
        Ok(())
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    revision: u64,
}

async fn remove(
    State(app): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(removal): http::JsonInput<Removal>,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&app, &headers, true).await?;
    edit(&workspace, |_, next| {
        let id = id.to_string();
        let idx = index(&next.tasks, &id, removal.revision)?;
        next.tasks.remove(idx);
        next.wake.remove_pending_for_task(&id, now_ms());
        Ok(())
    })
}

#[cfg(test)]
mod tests;
