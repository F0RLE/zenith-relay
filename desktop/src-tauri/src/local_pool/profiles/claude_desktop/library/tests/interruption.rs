use super::*;
use crate::{
    local_pool::{profiles::journal::interruption as cuts, state::DesktopState},
    storage_paths::StoragePaths,
};

fn recovery_path(root: &Path) -> PathBuf {
    StoragePaths::from_root(root)
        .claude_desktop_backup_root()
        .join("recovery.json")
}

#[test]
fn restart_resolves_each_claude_attach_and_restore_step_without_touching_foreign_profiles() {
    cuts::child(|root| {
        let root = fs::canonicalize(root).unwrap();
        let library = root.join("configLibrary");
        let recovery = recovery_path(&root);
        if recovery.exists() {
            assert!(restore(&library, &recovery).unwrap());
        } else {
            assert!(apply(&library, &recovery, &config("pool/model"), true).unwrap());
        }
    });
    for detach in [false, true] {
        for step in 1..=10 {
            let fixture = Fixture::new();
            fixture.write_meta(Some("other"));
            let foreign = fixture.library.join("other.json");
            fs::write(&foreign, b"{\"custom\":true}").unwrap();
            let record = recovery_path(&fixture.root);
            if detach {
                assert!(apply(&fixture.library, &record, &config("pool/model"), true).unwrap());
            }
            cuts::run(&fixture.root, step);
            let attached = detach != (step == 10);
            for _ in 0..2 {
                let _state = DesktopState::open(fixture.root.clone()).unwrap();
                assert_eq!(record.is_file(), attached);
                assert_eq!(fixture.profile().is_file(), attached);
                let bytes = read(&fixture.library.join("_meta.json")).unwrap();
                let meta = metadata(bytes.as_deref()).unwrap();
                assert_eq!(
                    meta["appliedId"],
                    if attached { PROFILE_ID } else { "other" }
                );
                assert_eq!(meta["custom"]["theme"], "dark");
                assert_eq!(meta["entries"][0]["custom"]["keep"], true);
                assert_eq!(fs::read(&foreign).unwrap(), b"{\"custom\":true}");
                assert!(!record.parent().unwrap().join("changes.enc").exists());
            }
        }
    }
}

#[test]
fn failed_final_claude_write_restores_both_prior_files() {
    let fixture = Fixture::new();
    fixture.write_meta(Some("other"));
    let meta = fixture.library.join("_meta.json");
    let before = fs::read(&meta).unwrap();
    crate::files::fail_next_atomic_write(meta.clone());
    let config = config("pool/model");
    assert!(apply(&fixture.library, &fixture.recovery, &config, true).is_err());
    assert_eq!(fs::read(meta).unwrap(), before);
    assert!(!fixture.profile().exists());
    assert!(!fixture.recovery.exists());
    assert!(!fixture.root.join("changes.enc").exists());
}

#[test]
fn interrupted_claude_attach_preserves_a_newer_native_selection_and_its_recovery() {
    cuts::child(|root| {
        let root = fs::canonicalize(root).unwrap();
        apply(
            &root.join("configLibrary"),
            &recovery_path(&root),
            &config("pool/model"),
            true,
        )
        .unwrap();
    });
    let fixture = Fixture::new();
    fixture.write_meta(Some("other"));
    cuts::run(&fixture.root, 9);
    fixture.write_meta(Some("new-selection"));
    let record = recovery_path(&fixture.root);
    let meta = fixture.library.join("_meta.json");
    let newer = fs::read(&meta).unwrap();
    for _ in 0..2 {
        let _state = DesktopState::open(fixture.root.clone()).unwrap();
        assert_eq!(fs::read(&meta).unwrap(), newer);
        assert!(record.is_file());
        assert!(fixture.profile().is_file());
        let conflicts = fs::read_dir(record.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|file| {
                file.file_name()
                    .to_string_lossy()
                    .starts_with("profile-conflict-")
            })
            .count();
        assert_eq!(conflicts, 1);
    }
}
