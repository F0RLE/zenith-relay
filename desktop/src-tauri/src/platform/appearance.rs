//! Small display preferences only. Account choices, server addresses, cached
//! reports, credentials and authorization decisions never enter this file.
use crate::{files, local_pool::DesktopState, storage_paths::StoragePaths};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, sync::Mutex};

const LIMIT: u64 = 8192;
const UNAVAILABLE: &str = "Appearance preferences unavailable";
static WRITER: Mutex<()> = Mutex::new(());
type Preferences = BTreeMap<String, String>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Columns {
    order: Vec<String>,
}

fn valid_columns(value: &str) -> bool {
    const IDS: &[&str] = &[
        "time",
        "status",
        "model",
        "reasoning",
        "connection",
        "timing",
        "speed",
        "tokens",
        "equivalent",
        "request",
    ];
    value.len() <= 1024
        && serde_json::from_str::<Columns>(value).is_ok_and(|columns| {
            columns.order.len() <= IDS.len()
                && columns
                    .order
                    .iter()
                    .enumerate()
                    .all(|(i, id)| IDS.contains(&id.as_str()) && !columns.order[..i].contains(id))
        })
}

fn valid(key: &str, value: &str) -> bool {
    match key {
        "relay.theme" => matches!(value, "light" | "dark" | "system"),
        "relay.mode" => matches!(value, "local" | "hosted"),
        "relay.firstSetup" => matches!(value, "active" | "off"),
        "relay.language" => {
            value == "system" || super::localization::language_direction(value).is_ok()
        }
        "relay.sidebarCollapsed" | "relay.accountsGroupByPlan" => matches!(value, "true" | "false"),
        "relay.launchApplicationAfterConnect" | "relay.profileSwitchBackupPrompt" => {
            matches!(value, "0" | "1")
        }
        "relay.usageRequestTableLayout" => valid_columns(value),
        _ => false,
    }
}

fn read(paths: &StoragePaths) -> Result<Preferences, &'static str> {
    let Some(bytes) = files::read_optional_regular_file_bounded(&paths.appearance_file(), LIMIT)
        .map_err(|_| UNAVAILABLE)?
    else {
        return Ok(Preferences::new());
    };
    let mut values: Preferences = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
    values.retain(|key, value| valid(key, value));
    Ok(values)
}

fn write(root: &Path, mut values: Preferences) -> Result<(), &'static str> {
    // One obsolete legacy setting must not prevent migration of the others.
    values.retain(|key, value| valid(key, value));
    if values.is_empty() {
        return Err("Invalid appearance preferences");
    }
    let _guard = WRITER.lock().map_err(|_| UNAVAILABLE)?;
    let paths = StoragePaths::from_root(root);
    files::ensure_real_directory(&paths.config_root()).map_err(|_| UNAVAILABLE)?;
    let mut current = read(&paths)?;
    current.extend(values);
    let bytes = serde_json::to_vec_pretty(&current).map_err(|_| UNAVAILABLE)?;
    if bytes.len() as u64 > LIMIT {
        return Err(UNAVAILABLE);
    }
    files::stage_private_write(&paths.appearance_file(), &bytes)
        .and_then(|stage| stage.commit())
        .map_err(|_| UNAVAILABLE)
}

#[tauri::command]
pub(crate) async fn get_appearance_preferences(
    state: tauri::State<'_, DesktopState>,
) -> Result<Preferences, &'static str> {
    let root = state.root.clone();
    tauri::async_runtime::spawn_blocking(move || read(&StoragePaths::from_root(root)))
        .await
        .map_err(|_| UNAVAILABLE)?
}

#[tauri::command]
pub(crate) async fn save_appearance_preferences(
    state: tauri::State<'_, DesktopState>,
    values: Preferences,
) -> Result<(), &'static str> {
    let root = state.root.clone();
    tauri::async_runtime::spawn_blocking(move || write(&root, values))
        .await
        .map_err(|_| UNAVAILABLE)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preference_updates_merge_and_never_overwrite_unreadable_files() {
        let root = files::test_temp_root("appearance");
        let paths = StoragePaths::from_root(&root);
        let save = |k: &str, v: &str| write(&root, Preferences::from([(k.into(), v.into())]));
        assert!(read(&paths).unwrap().is_empty());
        save("relay.theme", "dark").unwrap();
        save("relay.language", "ru").unwrap();
        save("relay.language", "zh-CN").unwrap();
        assert_eq!(read(&paths).unwrap()["relay.language"], "zh-CN");
        save("relay.language", "system").unwrap();
        assert_eq!(read(&paths).unwrap()["relay.language"], "system");
        assert!(super::super::localization::language_direction("system").is_err());
        save(
            "relay.usageRequestTableLayout",
            r#"{"order":["model","time"]}"#,
        )
        .unwrap();
        assert!(save("relay.language", "unknown").is_err());
        assert!(save("relay.usageRequestTableLayout", r#"{"order":["other"]}"#).is_err());
        assert!(
            save(
                "relay.usageRequestTableLayout",
                r#"{"order":["time","time"]}"#
            )
            .is_err()
        );
        assert!(save("relay.hosted.adminAddress", "invalid").is_err());
        assert!(save("relay.firstSetup", "connect:account").is_err());
        assert!(save("relay.theme", "invalid").is_err());
        assert_eq!(read(&paths).unwrap()["relay.theme"], "dark");
        assert_eq!(read(&paths).unwrap().len(), 3);
        save("relay.firstSetup", "active").unwrap();
        save("relay.firstSetup", "off").unwrap();
        assert_eq!(read(&paths).unwrap()["relay.firstSetup"], "off");
        write(
            &root,
            Preferences::from([
                ("relay.theme".into(), "light".into()),
                ("relay.hosted.adminAddress".into(), "invalid".into()),
            ]),
        )
        .unwrap();
        assert_eq!(read(&paths).unwrap()["relay.theme"], "light");
        assert!(
            !fs::read_to_string(paths.appearance_file())
                .unwrap()
                .contains("invalid")
        );
        fs::write(paths.appearance_file(), "broken").unwrap();
        assert!(save("relay.theme", "light").is_err());
        assert_eq!(fs::read(paths.appearance_file()).unwrap(), b"broken");
        fs::remove_dir_all(root).unwrap();
    }
}
