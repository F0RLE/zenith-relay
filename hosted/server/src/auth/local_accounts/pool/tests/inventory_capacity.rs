use super::*;
use crate::auth::local_accounts::store::MAX_ACCOUNTS;
use std::{fs, time::Instant};

fn inventory(store: &Store, size: usize) -> Vec<Account> {
    let models: Vec<_> = (0..10).map(|i| format!("fixture-model-{i}")).collect();
    (0..size)
        .map(|index| {
            let mut row = account(store);
            let registration = row.registration.as_mut().unwrap();
            registration.subject = format!("fixture-{index}");
            row.identity = registration.identity_key();
            row.label = format!("Fixture {index}");
            row.note = "synthetic note ".repeat(16);
            let credential = row.credential.as_mut().unwrap();
            credential.access = "a".repeat(2048);
            credential.refresh = Some("r".repeat(512));
            credential.id = Some("i".repeat(2048));
            row.operating.models = Some(models.clone());
            row.operating.allowed_models.clone_from(&models);
            row.operating.in_pool = true;
            row
        })
        .collect()
}

#[test]
fn an_oversized_account_set_cannot_replace_a_readable_inventory() {
    let root = tempfile::tempdir().unwrap();
    let store = fixture_store(root.path());
    let rows = inventory(&store, MAX_ACCOUNTS + 1);
    store.save(&rows[..1]).unwrap();
    let revision = store.inventory_epoch();
    assert_eq!(store.save(&rows), Err("too many local accounts"));
    assert_eq!(store.inventory_epoch(), revision);
    drop(store);
    let reopened = fixture_store(root.path());
    assert_eq!(reopened.accounts.len(), 1);
    assert_eq!(reopened.accounts[0].id, rows[0].id);
}

#[test]
#[ignore = "measures encrypted inventory writes in a disposable private directory"]
fn measure_encrypted_account_capacity_and_reopen() {
    use zenith_relay_vault_envelope::OVERHEAD;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("private");
    let site = root.path().join("web");
    let open = || Store::open("https://fixture.invalid", &dir, &site).unwrap();
    fs::create_dir(&site).unwrap();
    fs::create_dir(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Complete first-open migrations before measuring the same snapshot repeatedly.
    drop(open());
    let mut store = open();
    let mut rows = inventory(&store, MAX_ACCOUNTS);
    let file = dir.join("accounts.zhv");
    for count in [1, 128, 1000, MAX_ACCOUNTS] {
        let mut writes = Vec::new();
        for _ in 0..7 {
            rows[0].operating.revision = Uuid::new_v4();
            let start = Instant::now();
            store.save(&rows[..count]).unwrap();
            writes.push(start.elapsed().as_micros());
        }
        writes.sort_unstable();
        let bytes = fs::metadata(&file).unwrap().len();
        drop(store);
        let start = Instant::now();
        store = open();
        let reopen = start.elapsed().as_micros();
        assert_eq!(store.accounts.len(), count);
        assert_eq!(
            store.accounts[0].operating.revision,
            rows[0].operating.revision
        );
        assert_eq!(store.accounts[count - 1].id, rows[count - 1].id);
        eprintln!(
            "rows={count} encrypted_bytes={bytes} median_save_us={} max_save_us={} reopen_us={reopen}",
            writes[3], writes[6]
        );
    }
    // Add deterministic single-byte content up to the exact plaintext limit.
    let max_frame = 32 * 1024 * 1024 + OVERHEAD;
    let extra = max_frame - fs::metadata(&file).unwrap().len() as usize;
    rows[0].note.push_str(&"x".repeat(extra));
    store.save(&rows).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().len() as usize, max_frame);
    rows[0].note.push('x');
    let revision = store.inventory_epoch();
    assert_eq!(store.save(&rows), Err("local account workspace is full"));
    assert_eq!(store.inventory_epoch(), revision);
    drop(store);
    let store = open();
    assert_eq!(store.accounts[0].note.len() + 1, rows[0].note.len());
    assert_eq!(store.accounts.len(), MAX_ACCOUNTS);
}
