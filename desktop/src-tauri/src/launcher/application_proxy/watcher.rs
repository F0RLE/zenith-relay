use super::{
    Application, BTreeMap, DesktopState, Duration, Instance, Sessions, launch, process, settings,
};
use crate::local_pool::profiles::{application_protocol, codex};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

type Running = BTreeMap<Application, Vec<Instance>>;

pub(super) fn instances(apps: &[Application]) -> Result<Running, String> {
    let mut system = System::new().map_err(|_| "Could not inspect desktop applications")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    // Do not collect command lines for unrelated processes.
    let candidates: Vec<_> = system
        .processes()
        .values()
        .filter(|root| {
            apps.iter()
                .any(|app| app.matches_process_identity(root.name(), root.exe(), &[] as &[&str]))
        })
        .map(sysinfo::Process::pid)
        .collect();
    if candidates.is_empty() {
        return Ok(BTreeMap::new());
    }
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&candidates),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let mut result = Running::new();
    for pid in candidates {
        let Some(root) = system.process(pid) else {
            continue;
        };
        if root.cmd().is_empty() {
            // Without arguments a Chromium helper is indistinguishable from its root.
            continue;
        }
        for &app in apps {
            if !app.matches_process_identity(root.name(), root.exe(), root.cmd()) {
                continue;
            }
            let instance = Instance {
                pid: pid.as_u32(),
                started: root.start_time(),
                skydive: app == Application::Chatgpt
                    && root.cmd().iter().any(|arg| arg == "--open-skydive"),
            };
            result.entry(app).or_default().push(instance);
        }
    }
    Ok(result)
}

pub(super) fn has_proxy_argument(pid: u32, address: &str) -> bool {
    let Ok(mut system) = System::new() else {
        return false;
    };
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    let flag = format!("--proxy-server={address}");
    system
        .process(pid)
        .is_some_and(|root| root.cmd().iter().any(|arg| arg == flag.as_str()))
}

fn attached(state: &DesktopState, app: Application) -> bool {
    if app == Application::Chatgpt {
        return codex::profile_bindings(
            &crate::platform::default_codex_home(),
            &state.profile_backup_root(),
        )
        .is_ok_and(|bindings| bindings.iter().any(|binding| binding.active));
    }
    matches!(application_protocol::needs_reconnect(state, app), Ok(false))
}

#[derive(Clone, Eq, PartialEq)]
struct Offer {
    app: Application,
    instance: Instance,
    id: String,
}

type Seen = BTreeMap<Application, Offer>;

fn scan(state: &DesktopState, seen: &mut Seen) -> Result<Vec<Offer>, String> {
    let choices = settings::launch_proxies().inspect_err(|_| {
        // A broken preference file is not permission to retain an authenticated bridge.
        state.application_proxies.revoke(|_| true);
    })?;
    let apps: Vec<_> = choices.keys().copied().collect();
    let running = if apps.is_empty() {
        Running::new()
    } else {
        instances(&apps)?
    };
    let mut offers = reconcile(&state.application_proxies, seen, choices, &running);
    offers.retain(|offer| attached(state, offer.app));
    Ok(offers)
}

fn reconcile(
    sessions: &Sessions,
    seen: &mut Seen,
    choices: BTreeMap<Application, String>,
    running: &Running,
) -> Vec<Offer> {
    let current = |app: &Application, instance: &Instance, id: &String| {
        choices.get(app) == Some(id)
            && running
                .get(app)
                .is_some_and(|roots| roots.contains(instance))
    };
    seen.retain(|app, offer| current(app, &offer.instance, &offer.id));
    let mut sessions = sessions.lock();
    sessions.retain(|app, session| current(app, &session.instance, &session.id));
    let mut pending = Vec::new();
    for (app, id) in choices {
        // Don't guess which of two roots to reopen, or stall other apps' cleanup.
        let Some(&[instance]) = running.get(&app).map(Vec::as_slice) else {
            continue;
        };
        if sessions.contains_key(&app) || seen.contains_key(&app) {
            continue;
        }
        let offer = Offer { app, instance, id };
        seen.insert(app, offer.clone());
        pending.push(offer);
    }
    pending
}

fn message(app: Application, failed: bool) -> String {
    let name = process::desktop_name(app);
    let language = crate::platform::localization::current().map(|current| current.language);
    match (language.as_deref(), failed) {
        (Some("ru"), false) => format!(
            "{name} открыт без прокси Relay. Сохраните работу, полностью выйдите из приложения и нажмите ОК, чтобы открыть его через прокси. Чтобы оставить всё как есть, нажмите «Отмена»."
        ),
        (Some("ru"), true) => format!(
            "Не удалось открыть {name} через прокси. Полностью выйдите из приложения, проверьте подключение и путь запуска в Relay и повторите запуск из Relay."
        ),
        (Some("zh-CN"), false) => format!(
            "{name} 未使用 Relay 代理启动。请保存工作并完全退出应用，再单击“确定”以通过代理重新打开。单击“取消”可保持现状。"
        ),
        (Some("zh-CN"), true) => format!(
            "无法通过代理打开 {name}。请完全退出应用，检查 Relay 中的连接和启动路径，然后从 Relay 重试。"
        ),
        (_, false) => format!(
            "{name} was opened without the Relay proxy. Save your work and fully quit the app, then click OK to reopen it with the proxy. Cancel to leave it as is."
        ),
        (_, true) => format!(
            "Could not reopen {name} with the proxy. Fully quit the app, check the connection and launch path in Relay, then launch from Relay."
        ),
    }
}

fn prompt(handle: &AppHandle, offer: Offer) {
    let app = handle.clone();
    handle
        .dialog()
        .message(message(offer.app, false))
        .title("Zenith Relay")
        .buttons(MessageDialogButtons::OkCancel)
        .show(move |approved| {
            if !approved {
                return;
            }
            tauri::async_runtime::spawn(async move {
                let state = app.state::<DesktopState>();
                let _mutation = state.setup_guard().await;
                let owner = state.inner().clone();
                let result = tauri::async_runtime::spawn_blocking(move || {
                    if settings::launch_proxies()?.get(&offer.app) != Some(&offer.id)
                        || !attached(&owner, offer.app)
                    {
                        return Ok(());
                    }
                    launch(&owner, offer.app, offer.id, false, offer.instance.skydive)
                })
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    app.dialog()
                        .message(message(offer.app, true))
                        .title("Zenith Relay")
                        .show(|_| {});
                }
            });
        });
}

pub(crate) fn watch(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut seen = Seen::new();
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let state = app.state::<DesktopState>();
            // Serialize observation with launch, never user input with profile operations.
            let guard = state.setup_guard().await;
            let owner = state.inner().clone();
            let Ok((next, offers)) = tauri::async_runtime::spawn_blocking(move || {
                let offers = scan(&owner, &mut seen).unwrap_or_default();
                (seen, offers)
            })
            .await
            else {
                break;
            };
            drop(guard);
            seen = next;
            for offer in offers {
                prompt(&app, offer);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::application_proxy::{ApplicationBridge, Session};

    #[test]
    fn external_launch_prompts_once_per_instance_and_preserves_skydive() {
        let sessions = Sessions::default();
        let mut seen = Seen::new();
        let chat = Application::Chatgpt;
        let root = Instance {
            pid: 27,
            started: 8,
            skydive: true,
        };
        let choices = BTreeMap::from([(chat, "work".to_string())]);
        let mut running = Running::from([(chat, vec![root]), (Application::Opencode, vec![root])]);
        let first = reconcile(&sessions, &mut seen, choices.clone(), &running);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].app, chat);
        assert!(first[0].instance.skydive);
        assert!(reconcile(&sessions, &mut seen, choices.clone(), &running).is_empty());
        running.get_mut(&chat).unwrap()[0].started += 1;
        assert_eq!(
            reconcile(&sessions, &mut seen, choices.clone(), &running).len(),
            1
        );
        assert!(reconcile(&sessions, &mut seen, BTreeMap::new(), &running).is_empty());
        assert!(seen.is_empty());
    }

    #[test]
    fn ambiguous_roots_do_not_keep_a_closed_clients_bridge_alive() {
        let sessions = Sessions::default();
        let mut seen = Seen::new();
        let chat = Application::Chatgpt;
        let code = Application::Opencode;
        let root = Instance {
            pid: 27,
            started: 8,
            skydive: false,
        };
        let choices = BTreeMap::from([(chat, "work".to_string()), (code, "other".to_string())]);
        let mut running = Running::from([
            (chat, vec![root]),
            (
                code,
                vec![Instance { pid: 28, ..root }, Instance { pid: 29, ..root }],
            ),
        ]);
        sessions.lock().insert(
            chat,
            Session {
                id: "work".into(),
                instance: root,
                bridge: ApplicationBridge::start(chat, "http://127.0.0.1:3128").unwrap(),
            },
        );
        assert!(reconcile(&sessions, &mut seen, choices.clone(), &running).is_empty());
        assert!(sessions.lock().contains_key(&chat));
        running.remove(&chat);
        assert!(reconcile(&sessions, &mut seen, choices, &running).is_empty());
        assert!(sessions.lock().is_empty());
    }
}
