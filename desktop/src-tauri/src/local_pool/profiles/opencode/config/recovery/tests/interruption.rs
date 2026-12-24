use super::*;
use crate::local_pool::profiles::{journal::interruption as cuts, opencode::config::update_config};

fn attach(state: &DesktopState, path: &Path) {
    let before = fs::read(path).unwrap();
    let managed = json!({"model":"zenith-relay/test","theme":"custom"});
    let config = managed.as_object().unwrap();
    update_config(state, path, Some(&before), config, &[], false).unwrap();
}

#[test]
fn restart_resolves_both_sides_of_opencode_attach_and_explicit_restore() {
    cuts::child(|root| {
        let state = DesktopState::open(root.to_owned()).unwrap();
        let path = root.join("client/opencode.json");
        if backup_name_path(&state).is_file() {
            assert!(restore_saved_config(&state, &path).unwrap());
        } else {
            attach(&state, &path);
        }
    });
    for (restore, commit) in [(false, 7), (true, 10)] {
        for step in 1..=commit {
            with_config("oc", |state, path| {
                let root = path.parent().unwrap().parent().unwrap();
                write_value(path, json!({"model":"native/prior","theme":"custom"}));
                let original = fs::read(path).unwrap();
                if restore {
                    assert!(backup_original_config(state, path, Some("Prior")).unwrap());
                    attach(state, path);
                }
                cuts::run(root, step);
                let attached = restore != (step == commit);
                for _ in 0..2 {
                    let reopened = DesktopState::open(root.to_owned()).unwrap();
                    let config = read_config(path).unwrap();
                    assert_eq!(config["theme"], "custom");
                    let model = if attached {
                        "zenith-relay/test"
                    } else {
                        "native/prior"
                    };
                    assert_eq!(config["model"], model);
                    assert_eq!(backup_path(&reopened).is_file(), attached);
                    assert_eq!(backup_name_path(&reopened).is_file(), restore && attached);
                    if attached {
                        assert_eq!(fs::read(backup_path(&reopened)).unwrap(), original);
                    }
                    assert!(!reopened.opencode_backup_root().join("changes.enc").exists());
                }
            });
        }
    }
}

#[test]
fn opencode_rejects_stale_inputs_or_an_inconsistent_snapshot_before_editing() {
    with_config("oc-conflict", |state, path| {
        let current = br#"{"model":"foreign/new"}"#;
        fs::write(path, current).unwrap();
        let new = json!({"model":"zenith-relay/test"});
        let config = new.as_object().unwrap();
        let update = |before: &[u8]| update_config(state, path, Some(before), config, &[], false);
        assert_eq!(update(b"{}").unwrap_err().code, ErrorCode::Conflict);
        assert!(!backup_path(state).exists());
        fs::write(backup_name_path(state), "Older").unwrap();
        assert_eq!(
            update(current).unwrap_err().code,
            ErrorCode::RecoveryRequired
        );
        fs::write(backup_path(state), b"{}").unwrap();
        fs::write(missing_marker_path(state), b"missing").unwrap();
        assert_eq!(
            update(current).unwrap_err().code,
            ErrorCode::RecoveryRequired
        );
        assert_eq!(fs::read(path).unwrap(), current);
        assert_eq!(fs::read(backup_name_path(state)).unwrap(), b"Older");
    });
}
