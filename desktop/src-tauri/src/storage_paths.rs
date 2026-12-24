use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

pub(crate) const fn directory_name(linux: bool, dev: bool) -> &'static str {
    match (linux, dev) {
        (true, false) => "zenith-relay",
        (true, true) => "zenith-relay-dev",
        (false, false) => "Zenith Relay",
        (false, true) => "Zenith Relay Dev",
    }
}

pub(crate) const RELAY_DIRECTORY: &str =
    directory_name(cfg!(target_os = "linux"), cfg!(debug_assertions));

/// Explicit data roots (including fixtures and ZENITH_RELAY_DEV_DATA_DIR)
/// are self-contained. Only the default system root uses sibling OS locations.
#[derive(Clone, Debug)]
pub(crate) struct StoragePaths {
    root: PathBuf,
    system: Option<Arc<SystemFolders>>,
}

#[derive(Debug)]
struct SystemFolders {
    root: PathBuf,
    config: PathBuf,
    cache: PathBuf,
    logs: PathBuf,
}

impl SystemFolders {
    fn linux(home: &Path, name: &str, resolve: impl Fn(&str) -> Option<PathBuf>) -> Self {
        let base = |key: &str, default: &str| {
            resolve(key)
                .filter(|path| {
                    path.is_absolute()
                        && !path
                            .components()
                            .any(|c| c == std::path::Component::ParentDir)
                })
                .unwrap_or_else(|| home.join(default))
                .join(name)
        };
        let root = base("XDG_DATA_HOME", ".local/share");
        let config = base("XDG_CONFIG_HOME", ".config");
        let cache = base("XDG_CACHE_HOME", ".cache");
        let logs = base("XDG_STATE_HOME", ".local/state");
        // An XDG override can point several categories at the same parent.
        // Never present the data or configuration directory as disposable cache.
        let separate = |path: &Path, others: [&Path; 2], child: &str| {
            if path == root || others.contains(&path) {
                path.join(child)
            } else {
                path.to_owned()
            }
        };
        Self {
            config: separate(&config, [&cache, &logs], "config"),
            cache: separate(&cache, [&config, &logs], "cache"),
            logs: separate(&logs, [&config, &cache], "logs"),
            root,
        }
    }

    fn macos(home: &Path, name: &str) -> Self {
        let library = home.join("Library");
        let root = library.join("Application Support").join(name);
        Self {
            config: root.join("config"),
            cache: library.join("Caches").join(name),
            logs: library.join("Logs").join(name),
            root,
        }
    }

    fn for_name(name: &str) -> Option<Self> {
        if cfg!(windows) {
            return None;
        }
        let home = std::env::home_dir().filter(|path| path.is_absolute())?;
        if cfg!(target_os = "macos") {
            Some(Self::macos(&home, name))
        } else {
            Some(Self::linux(&home, name, |key| {
                std::env::var_os(key).map(PathBuf::from)
            }))
        }
    }
}

#[cfg(debug_assertions)]
pub(crate) fn release_roots(parent: &Path) -> Vec<PathBuf> {
    let name = directory_name(cfg!(target_os = "linux"), false);
    let mut roots = vec![parent.join("Zenith Relay")];
    if let Some(system) = SystemFolders::for_name(name) {
        roots.extend([system.root, system.config, system.cache, system.logs]);
    }
    roots
}

impl StoragePaths {
    pub(crate) fn from_root(root: impl AsRef<Path>) -> Self {
        static SYSTEM: OnceLock<Option<Arc<SystemFolders>>> = OnceLock::new();
        let root = root.as_ref().to_path_buf();
        let system = SYSTEM
            .get_or_init(|| {
                #[cfg(debug_assertions)]
                if std::env::var_os("ZENITH_RELAY_DEV_DATA_DIR").is_some() {
                    return None;
                }
                SystemFolders::for_name(RELAY_DIRECTORY).map(Arc::new)
            })
            .as_ref()
            .filter(|dirs| dirs.root == root)
            .cloned();
        Self { root, system }
    }

    #[cfg(test)]
    pub(crate) fn test_system(home: &Path, linux: bool) -> Self {
        let name = directory_name(linux, false);
        let folders = if linux {
            SystemFolders::linux(home, name, |_| None)
        } else {
            SystemFolders::macos(home, name)
        };
        Self {
            root: folders.root.clone(),
            system: Some(Arc::new(folders)),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn config_root(&self) -> PathBuf {
        self.system
            .as_ref()
            .map_or_else(|| self.root.join("config"), |dirs| dirs.config.clone())
    }

    pub(crate) fn appearance_file(&self) -> PathBuf {
        self.config_root().join("appearance.json")
    }

    pub(crate) fn data_root(&self) -> PathBuf {
        self.root.join("data")
    }

    pub(crate) fn database_root(&self) -> PathBuf {
        self.data_root().join("database")
    }

    pub(crate) fn database_file(&self) -> PathBuf {
        self.database_root().join("relay.sqlite")
    }

    pub(crate) fn vault_root(&self) -> PathBuf {
        self.data_root().join("vault")
    }

    pub(crate) fn catalog_root(&self) -> PathBuf {
        self.cache_root().join("catalogs")
    }

    pub(crate) fn pricing_catalog_file(&self) -> PathBuf {
        self.catalog_root().join("litellm-prices.json")
    }

    pub(crate) fn model_metadata_catalog_file(&self) -> PathBuf {
        self.catalog_root().join("models-dev.json")
    }

    pub(crate) fn application_launch_settings_file(&self) -> PathBuf {
        self.config_root().join("application-launch.json")
    }

    pub(crate) fn hosted_loopback_ca_file(&self) -> PathBuf {
        self.config_root().join("hosted-loopback-ca.json")
    }

    pub(crate) fn ui_language_file(&self) -> PathBuf {
        self.config_root().join("ui-language.json")
    }

    pub(crate) fn migration_root(&self) -> PathBuf {
        self.data_root().join("migrations")
    }

    pub(crate) fn keyring_migration_marker(&self) -> PathBuf {
        self.migration_root().join("keyring-v1.complete")
    }

    pub(crate) fn cache_root(&self) -> PathBuf {
        self.system
            .as_ref()
            .map_or_else(|| self.root.join("cache"), |dirs| dirs.cache.clone())
    }

    pub(crate) fn transient_root(&self) -> PathBuf {
        self.root.join("temp")
    }

    pub(crate) fn profiles_root(&self) -> PathBuf {
        self.root.join("profiles")
    }

    pub(crate) fn webview_root(&self) -> PathBuf {
        self.profiles_root().join("desktop")
    }

    pub(crate) fn hosted_webviews_root(&self) -> PathBuf {
        self.profiles_root().join("hosted")
    }

    pub(crate) fn exports_root(&self) -> PathBuf {
        self.root.join("exports")
    }

    pub(crate) fn logs_root(&self) -> PathBuf {
        self.system
            .as_ref()
            .map_or_else(|| self.root.join("logs"), |dirs| dirs.logs.clone())
    }

    pub(crate) fn error_logs_root(&self) -> PathBuf {
        self.logs_root().join("errors")
    }

    pub(crate) fn crash_logs_root(&self) -> PathBuf {
        self.logs_root().join("crashes")
    }

    pub(crate) fn operation_logs_root(&self) -> PathBuf {
        self.logs_root().join("operations")
    }

    pub(crate) fn recovery_root(&self) -> PathBuf {
        self.root.join("recovery")
    }

    pub(crate) fn profile_backup_root(&self) -> PathBuf {
        self.recovery_root().join("applications").join("chatgpt")
    }

    pub(crate) fn history_repair_backup_root(&self) -> PathBuf {
        self.recovery_root()
            .join("operations")
            .join("history-repair")
    }

    pub(crate) fn claude_desktop_recovery_file(&self) -> PathBuf {
        self.claude_desktop_backup_root().join("connection.json")
    }

    pub(crate) fn claude_desktop_backup_root(&self) -> PathBuf {
        self.recovery_root().join("applications/claude-desktop")
    }

    pub(crate) fn opencode_backup_root(&self) -> PathBuf {
        self.recovery_root().join("applications").join("opencode")
    }
}

#[cfg(test)]
mod tests {
    use super::{StoragePaths, SystemFolders, directory_name};
    use std::path::PathBuf;

    #[test]
    fn platform_folders_are_distinct_for_release_dev_and_xdg_overrides() {
        let home = std::env::temp_dir().join("synthetic-home");
        let mac = SystemFolders::macos(&home, directory_name(false, false));
        assert_eq!(
            mac.root,
            home.join("Library/Application Support/Zenith Relay")
        );
        assert_eq!(mac.cache, home.join("Library/Caches/Zenith Relay"));
        assert_eq!(mac.logs, home.join("Library/Logs/Zenith Relay"));
        assert_eq!(mac.config, mac.root.join("config"));
        assert_eq!(directory_name(false, true), "Zenith Relay Dev");
        let linux = SystemFolders::linux(&home, directory_name(true, false), |key| {
            Some(if key == "XDG_CONFIG_HOME" {
                home.join("config")
            } else {
                "relative".into()
            })
        });
        assert_eq!(linux.root, home.join(".local/share/zenith-relay"));
        assert_eq!(linux.config, home.join("config/zenith-relay"));
        assert_eq!(linux.cache, home.join(".cache/zenith-relay"));
        assert_eq!(linux.logs, home.join(".local/state/zenith-relay"));
        let shared =
            SystemFolders::linux(&home, directory_name(true, true), |_| Some(home.clone()));
        assert_eq!(shared.root, home.join("zenith-relay-dev"));
        assert_eq!(shared.cache, shared.root.join("cache"));
        assert_eq!(shared.logs, shared.root.join("logs"));
        assert_eq!(shared.config, shared.root.join("config"));
    }

    #[test]
    fn durable_transient_recovery_and_export_paths_do_not_overlap() {
        let root = PathBuf::from("storage-root");
        let paths = StoragePaths::from_root(&root);

        assert_eq!(
            paths.database_file(),
            root.join("data/database/relay.sqlite")
        );
        assert_eq!(paths.vault_root(), root.join("data/vault"));
        assert_eq!(
            paths.application_launch_settings_file(),
            root.join("config/application-launch.json")
        );
        assert_eq!(
            paths.pricing_catalog_file(),
            root.join("cache/catalogs/litellm-prices.json")
        );
        assert_eq!(paths.webview_root(), root.join("profiles/desktop"));
        assert_eq!(paths.hosted_webviews_root(), root.join("profiles/hosted"));
        assert_eq!(paths.transient_root(), root.join("temp"));
        assert_eq!(paths.exports_root(), root.join("exports"));
        assert_eq!(paths.logs_root(), root.join("logs"));
        assert_eq!(paths.error_logs_root(), root.join("logs/errors"));
        assert_eq!(paths.crash_logs_root(), root.join("logs/crashes"));
        assert_eq!(paths.operation_logs_root(), root.join("logs/operations"));
        assert_eq!(
            paths.history_repair_backup_root(),
            root.join("recovery/operations/history-repair")
        );
    }
}
