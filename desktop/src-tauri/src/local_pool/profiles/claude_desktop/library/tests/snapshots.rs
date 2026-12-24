use super::*;

#[test]
fn manual_restore_switches_back_after_an_external_selection_with_or_without_attach() {
    for attach in [false, true] {
        let fixture = Fixture::new();
        fixture.write_meta(Some("other"));
        let foreign = fixture.library.join("other.json");
        fs::write(&foreign, b"{\"custom\":true}").unwrap();
        create_snapshot(&fixture.library, &fixture.recovery, "Saved").unwrap();
        if attach {
            apply(
                &fixture.library,
                &fixture.recovery,
                &config("pool/model"),
                true,
            )
            .unwrap();
        }
        let path = fixture.library.join("_meta.json");
        let mut meta = metadata(Some(&fs::read(&path).unwrap())).unwrap();
        meta["entries"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"new","name":"New"}));
        meta["appliedId"] = json!("new");
        meta["custom"]["theme"] = json!("light");
        fs::write(&path, serialize(&meta).unwrap()).unwrap();
        let plan = prepare_restore(&fixture.library, &fixture.recovery)
            .unwrap()
            .unwrap();
        assert!(plan.changes_client());
        plan.apply().unwrap();
        let restored = metadata(Some(&fs::read(&path).unwrap())).unwrap();
        assert_eq!(restored["appliedId"], "other");
        assert_eq!(restored["custom"]["theme"], "light");
        assert!(has_entry(&restored, "new"));
        assert_eq!(fs::read(&foreign).unwrap(), b"{\"custom\":true}");
        assert!(!fixture.recovery.exists());
    }
}

#[test]
fn manual_restore_of_default_rechecks_changes_during_shutdown() {
    let fixture = Fixture::new();
    fixture.write_meta(None);
    create_snapshot(&fixture.library, &fixture.recovery, "Default").unwrap();
    fixture.write_meta(Some("other"));
    let prepare = || {
        prepare_restore(&fixture.library, &fixture.recovery)
            .unwrap()
            .unwrap()
    };
    let plan = prepare();
    let path = fixture.library.join("_meta.json");
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(b' ');
    fs::write(&path, &bytes).unwrap();
    assert_eq!(plan.apply().unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(fixture.recovery.exists());
    prepare().apply().unwrap();
    let restored = metadata(Some(&fs::read(path).unwrap())).unwrap();
    assert!(restored.get("appliedId").is_none());
    assert!(has_entry(&restored, "other"));
}

#[test]
fn missing_saved_profile_blocks_manual_restore_without_consuming_the_record() {
    let fixture = Fixture::new();
    fixture.write_meta(Some("other"));
    create_snapshot(&fixture.library, &fixture.recovery, "Saved").unwrap();
    fixture.write_meta(None);
    assert!(prepare_restore(&fixture.library, &fixture.recovery).is_err());
    assert!(fixture.recovery.exists());
    let path = fixture.library.join("other.json");
    fs::write(&path, b"{}").unwrap();
    let plan = prepare_restore(&fixture.library, &fixture.recovery)
        .unwrap()
        .unwrap();
    fs::write(&path, br#"{"changed":true}"#).unwrap();
    assert_eq!(plan.apply().unwrap_err().code, ErrorCode::Conflict);
    assert!(fixture.recovery.exists());
}

#[test]
fn explicit_snapshot_does_not_connect_or_change_claude_files() {
    let fixture = Fixture::new();
    fixture.write_meta(Some("other"));
    let meta_path = fixture.library.join("_meta.json");
    let before = fs::read(&meta_path).unwrap();
    assert!(create_snapshot(&fixture.library, &fixture.recovery, " Before Claude ").unwrap());
    assert!(!check_restore(&fixture.library, &fixture.recovery).unwrap());
    let status = inspect(&fixture.library, &fixture.recovery).unwrap();
    assert_eq!(status.snapshot_name.as_deref(), Some("Before Claude"));
    assert!(status.created_at_ms.unwrap() > 0);
    assert!(status.has_recovery);
    assert!(!status.configured);
    assert!(!fixture.profile().exists());
    assert_eq!(fs::read(&meta_path).unwrap(), before);
    let record = fs::read(&fixture.recovery).unwrap();
    assert!(!create_snapshot(&fixture.library, &fixture.recovery, "Do not replace").unwrap());
    assert_eq!(fs::read(&fixture.recovery).unwrap(), record);
    assert!(restore(&fixture.library, &fixture.recovery).unwrap());
    assert_eq!(fs::read(&meta_path).unwrap(), before);
    assert!(!fixture.recovery.exists());
}

#[test]
fn attach_and_refresh_preserve_named_snapshot_and_restore_the_prior_selection() {
    let fixture = Fixture::new();
    fixture.write_meta(Some("other"));
    create_snapshot(&fixture.library, &fixture.recovery, "Before connection").unwrap();
    let created = inspect(&fixture.library, &fixture.recovery)
        .unwrap()
        .created_at_ms;
    for select in [true, false] {
        apply(
            &fixture.library,
            &fixture.recovery,
            &config("pool/model"),
            select,
        )
        .unwrap();
        let status = inspect(&fixture.library, &fixture.recovery).unwrap();
        assert!(status.configured);
        assert_eq!(status.snapshot_name.as_deref(), Some("Before connection"));
        assert_eq!(status.created_at_ms, created);
    }
    assert!(restore(&fixture.library, &fixture.recovery).unwrap());
    let meta = metadata(Some(&fs::read(fixture.library.join("_meta.json")).unwrap())).unwrap();
    assert_eq!(meta["appliedId"], "other");
    assert!(!fixture.profile().exists());
}

#[test]
fn invalid_snapshot_names_and_unowned_profiles_cannot_create_a_snapshot() {
    let fixture = Fixture::new();
    for name in ["".to_owned(), "bad\nname".to_owned(), "x".repeat(81)] {
        assert!(create_snapshot(&fixture.library, &fixture.recovery, &name).is_err());
        assert!(!fixture.recovery.exists());
    }
    fs::write(fixture.profile(), b"foreign profile").unwrap();
    assert!(create_snapshot(&fixture.library, &fixture.recovery, "Before Claude").is_err());
    assert!(!fixture.recovery.exists());
    assert_eq!(fs::read(fixture.profile()).unwrap(), b"foreign profile");
}

#[test]
fn automatic_recovery_is_not_replaced_by_an_explicit_snapshot() {
    let fixture = Fixture::new();
    apply(
        &fixture.library,
        &fixture.recovery,
        &config("pool/model"),
        true,
    )
    .unwrap();
    let before = fs::read(&fixture.recovery).unwrap();
    assert!(!create_snapshot(&fixture.library, &fixture.recovery, "Later").unwrap());
    assert_eq!(fs::read(&fixture.recovery).unwrap(), before);
}
