use super::*;

fn source(id: &str) -> ProviderSourceRecord {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": "Synthetic", "enabled": true, "inPool": false,
        "baseUrl": "https://provider.example.test/v1", "secretRef": format!("source:{id}"),
        "wireApi": "responses", "models": ["test"], "lastTestAt": null,
        "lastTestStatus": null, "lastError": null
    }))
    .unwrap()
}

#[test]
fn source_revisions_survive_reopen_and_merge_only_observations() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut record = source("source-one");
    store.upsert_source(record.clone()).unwrap();
    let (_, first) = store.source_refresh_scope(&record.id).unwrap();
    assert_eq!(
        store
            .source_refresh_scope(&record.id)
            .ok()
            .map(|(_, fence)| fence.revision()),
        Some(first.identity().auth_revision)
    );
    let mut changes = store.refresh_changes();
    store
        .apply_source_refresh(&first, |value| {
            value.models = vec!["observed".into()];
            value.last_test_status = Some("ok".into());
            Ok(())
        })
        .unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    assert_eq!(store.source_refresh_scope(&record.id).unwrap().1, first);
    record = store.source(&record.id).unwrap().clone();
    record.priority = 7;
    store.upsert_source(record.clone()).unwrap();
    assert_eq!(store.source_refresh_scope(&record.id).unwrap().1, first);
    record.base_url = "https://changed.example.test/v1".into();
    store.upsert_source(record.clone()).unwrap();
    let error = store
        .apply_source_refresh::<()>(&first, |_| panic!("stale source read must not run"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    store.upsert_source(source("source-one")).unwrap();
    assert!(store.ensure_source_refresh_current(&first).is_err());
    let (_, restored) = store.source_refresh_scope("source-one").unwrap();
    store.replace_records(Vec::new(), Vec::new()).unwrap();
    store.upsert_source(source("source-one")).unwrap();
    let (_, readded) = store.source_refresh_scope("source-one").unwrap();
    assert_ne!(restored, readded);
    let revision_json = store
        .database
        .state_json(STATE_SOURCE_REVISIONS)
        .unwrap()
        .unwrap();
    assert!(!revision_json.contains("provider.example"));
    assert!(!revision_json.contains("secret"));
    drop(store);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(
        reopened.source_refresh_scope("source-one").unwrap().1,
        readded
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_refresh_publishes_only_after_commit_and_keeps_neighbor_observations() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut original = source("source-one");
    let mut neighbor = source("source-two");
    original.normalize();
    neighbor.normalize();
    store.upsert_source(original.clone()).unwrap();
    store.upsert_source(neighbor.clone()).unwrap();
    let seen_at = "2026-10-25T00:00:01Z";
    store
        .touch_usage("missing-key", &neighbor.id, seen_at)
        .unwrap();
    neighbor.last_used_at = Some(seen_at.into());
    let neighbor_models = store.source(&neighbor.id).unwrap().models.as_ptr();
    let (live, fence) = store.source_refresh_scope(&original.id).unwrap();
    assert!(std::ptr::eq(live, &store.sources()[0]));
    assert_eq!(store.source_refresh_fence(&original.id).unwrap(), fence);
    let changes = store.refresh_changes();
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_source_refresh BEFORE UPDATE ON app_state
             WHEN NEW.key = 'sources' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
        )
        .unwrap();
    let apply = |source: &mut ProviderSourceRecord| {
        source.base_url = "https://updated.example.test/v1".into();
        source.models = vec!["observed".into()];
        source.last_test_status = Some("ok".into());
        source.normalize();
        Ok(())
    };
    assert!(store.apply_source_refresh(&fence, apply).is_err());
    assert_eq!(store.sources(), &[original.clone(), neighbor.clone()]);
    assert!(!changes.has_changed().unwrap());
    connection
        .execute_batch("DROP TRIGGER reject_source_refresh;")
        .unwrap();
    let applied = store.apply_source_refresh(&fence, apply).unwrap();
    assert_eq!(applied.previous_source, original);
    assert!(changes.has_changed().unwrap());
    assert_eq!(
        store
            .source_at_refresh_endpoint(&fence, &original.base_url)
            .unwrap_err()
            .code,
        ErrorCode::Conflict,
    );
    assert_eq!(
        store
            .source_at_refresh_endpoint(&fence, &applied.source.base_url)
            .unwrap(),
        &applied.source,
    );
    assert_eq!(store.sources()[1].models.as_ptr(), neighbor_models);
    drop(store);
    drop(connection);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.sources(), &[applied.source, neighbor]);
    reopened.ensure_source_refresh_current(&fence).unwrap();
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_refresh_rollback_keeps_later_usage_and_neighbor_revisions() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut original = source("source-one");
    original.last_test_status = Some("error".into());
    original.last_error = Some("old_catalog_error".into());
    let mut neighbor = source("source-two");
    let mut key = LocalGatewayKeyRecord {
        id: "key".into(),
        label: "Synthetic".into(),
        enabled: true,
        system: false,
        secret_ref: "key:synthetic".into(),
        created_at: "2026-10-25T00:00:00Z".into(),
        last_used_at: None,
    };
    store
        .replace_records(vec![original.clone(), neighbor.clone()], vec![key.clone()])
        .unwrap();
    let fence = store.source_refresh_fence(&original.id).unwrap();
    let neighbor_fence = store.source_refresh_fence(&neighbor.id).unwrap();
    let applied = store
        .apply_source_refresh(&fence, |source| {
            source.models = vec!["observed".into()];
            source.last_test_status = Some("ok".into());
            source.last_error = None;
            Ok(())
        })
        .unwrap();
    let mut diagnosed = applied.source.clone();
    diagnosed.last_error = Some(zenith_relay_core::error_codes::SOURCE_RUNTIME_INVALID.into());
    store.upsert_source(diagnosed.clone()).unwrap();
    let seen_at = "2026-10-25T00:00:01Z";
    store.touch_usage(&key.id, &original.id, seen_at).unwrap();
    store.touch_usage(&key.id, &neighbor.id, seen_at).unwrap();
    for usage in [
        &mut original.last_used_at,
        &mut neighbor.last_used_at,
        &mut diagnosed.last_used_at,
        &mut key.last_used_at,
    ] {
        *usage = Some(seen_at.into());
    }

    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_source_revision BEFORE UPDATE ON app_state
             WHEN NEW.key = 'source_refresh_revisions'
             BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
        )
        .unwrap();
    let changes = store.refresh_changes();
    assert!(store.rollback_source_refresh(&applied).is_err());
    assert!(!changes.has_changed().unwrap());
    assert_eq!(store.source(&original.id), Some(&diagnosed));
    store.ensure_source_refresh_current(&fence).unwrap();
    connection
        .execute_batch("DROP TRIGGER reject_source_revision;")
        .unwrap();

    assert!(store.rollback_source_refresh(&applied).unwrap());
    assert!(changes.has_changed().unwrap());
    assert_eq!(store.source(&original.id), Some(&original));
    let restored_fence = store.source_refresh_fence(&original.id).unwrap();
    assert_ne!(restored_fence, fence);
    drop(store);
    drop(connection);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.sources(), &[original, neighbor]);
    assert_eq!(reopened.keys(), &[key]);
    reopened
        .ensure_source_refresh_current(&restored_fence)
        .unwrap();
    reopened
        .ensure_source_refresh_current(&neighbor_fence)
        .unwrap();
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_source_refresh_rollback_leaves_the_current_record_untouched() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let source = source("source-one");
    store.upsert_source(source.clone()).unwrap();
    let fence = store.source_refresh_fence(&source.id).unwrap();
    let applied = store
        .apply_source_refresh(&fence, |source| {
            source.models = vec!["observed".into()];
            Ok(())
        })
        .unwrap();
    let mut edited = applied.source.clone();
    edited.priority += 1;
    store.upsert_source(edited.clone()).unwrap();
    store.ensure_source_refresh_current(&fence).unwrap();
    assert!(!store.rollback_source_refresh(&applied).unwrap());
    assert_eq!(store.source(&source.id), Some(&edited));

    // Even an identical replacement has a different incarnation.
    store.replace_records(Vec::new(), Vec::new()).unwrap();
    store.upsert_source(applied.source.clone()).unwrap();
    assert!(!store.rollback_source_refresh(&applied).unwrap());
    assert_eq!(store.source(&source.id), Some(&applied.source));
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_save_and_rollback_preserve_usage_newer_than_the_edit() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut original = source("source-one");
    store.upsert_source(original.clone()).unwrap();
    let mut updated = original.clone();
    updated.enabled = false;
    let first_use = "2026-10-25T00:00:01Z";
    let last_use = "2026-10-25T00:00:02Z";
    store.touch_usage("key", &original.id, first_use).unwrap();

    let saved = store.save_source_with_rollback(&updated).unwrap();
    assert_eq!(
        store.source(&original.id).unwrap().last_used_at.as_deref(),
        Some(first_use)
    );
    store.touch_usage("key", &original.id, last_use).unwrap();
    assert!(store.rollback_saved_source(&saved).unwrap());
    original.last_used_at = Some(last_use.into());
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.source(&original.id), Some(&original));
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_edit_and_priority_rollback_keep_new_observations() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let first = source("source-one");
    let second = source("source-two");
    let unrelated = source("source-three");
    let mut key = LocalGatewayKeyRecord {
        id: "key".into(),
        label: "Synthetic".into(),
        enabled: true,
        system: false,
        secret_ref: "key:synthetic".into(),
        created_at: "2026-10-25T00:00:00Z".into(),
        last_used_at: None,
    };
    let before = vec![first, second, unrelated];
    store
        .replace_records(before.clone(), vec![key.clone()])
        .unwrap();
    let original_fence = store.source_refresh_fence(&before[0].id).unwrap();
    let neighbor_fence = store.source_refresh_fence(&before[1].id).unwrap();
    let unrelated_models = store.sources()[2].models.as_ptr();
    let mut changed = before[0].clone();
    changed.enabled = false;
    changed.priority = 9;
    let priorities = BTreeMap::from([(before[0].id.clone(), 2), (before[1].id.clone(), 1)]);
    let first_use = "2026-10-25T00:00:01Z";
    let last_use = "2026-10-25T00:00:02Z";
    let edit = store.prepare_source_edit(changed, &priorities).unwrap();
    store
        .touch_usage(&key.id, &before[0].id, first_use)
        .unwrap();
    let saved = store.save_source_edit(edit).unwrap().unwrap();
    let edit_fence = store.source_refresh_fence(&before[0].id).unwrap();
    assert_ne!(edit_fence, original_fence);
    assert!(!store.sources()[0].enabled);
    assert_eq!(store.sources()[0].priority, 2);
    assert_eq!(store.sources()[1].priority, 1);
    assert_eq!(store.sources()[0].last_used_at.as_deref(), Some(first_use));
    assert_eq!(store.sources()[2].models.as_ptr(), unrelated_models);
    store
        .ensure_source_refresh_current(&neighbor_fence)
        .unwrap();

    let mut diagnosed = store.sources()[0].clone();
    diagnosed.last_error = Some(zenith_relay_core::error_codes::SOURCE_RUNTIME_INVALID.into());
    store.upsert_source(diagnosed.clone()).unwrap();
    store
        .apply_source_refresh(&neighbor_fence, |source| {
            source.models = vec!["newly-discovered".into()];
            source.last_test_status = Some("ok".into());
            Ok(())
        })
        .unwrap();
    store.touch_usage(&key.id, &before[1].id, last_use).unwrap();
    store.rollback_source_edit(saved).unwrap();
    assert_eq!(store.sources()[2].models.as_ptr(), unrelated_models);
    assert!(store.ensure_source_refresh_current(&edit_fence).is_err());
    store
        .ensure_source_refresh_current(&neighbor_fence)
        .unwrap();
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    let mut expected = before;
    expected[0].last_used_at = Some(first_use.into());
    expected[0].last_error = diagnosed.last_error;
    expected[1].last_used_at = Some(last_use.into());
    expected[1].models = vec!["newly-discovered".into()];
    expected[1].last_test_status = Some("ok".into());
    key.last_used_at = Some(last_use.into());
    assert_eq!(reopened.sources(), &expected);
    assert_eq!(reopened.keys(), &[key]);
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unknown_priority_target_rejects_the_whole_source_edit() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let before = vec![source("first"), source("second")];
    store.replace_records(before.clone(), Vec::new()).unwrap();
    let fence = store.source_refresh_fence("first").unwrap();
    let mut updated = before[0].clone();
    updated.enabled = false;
    let priorities = BTreeMap::from([("second".into(), 2), ("unknown".into(), 3)]);

    let error = store
        .prepare_source_edit(updated, &priorities)
        .and_then(|edit| store.save_source_edit(edit))
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert_eq!(store.sources(), &before);
    store.ensure_source_refresh_current(&fence).unwrap();
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.sources(), &before);
    reopened.ensure_source_refresh_current(&fence).unwrap();
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_deletion_rollback_restores_order_without_reviving_old_refreshes() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let left = source("left");
    let target = source("target");
    let mut right = source("right");
    let sources = vec![left.clone(), target.clone(), right.clone()];
    store.replace_records(sources, Vec::new()).unwrap();
    let removed_fence = store.source_refresh_fence(&target.id).unwrap();
    let neighbor_fence = store.source_refresh_fence(&right.id).unwrap();

    let removed = store.remove_source(&target.id).unwrap();
    assert_eq!(store.sources(), &[left.clone(), right.clone()]);
    let seen_at = "2026-10-25T00:00:01Z";
    store.touch_usage("key", &right.id, seen_at).unwrap();
    store.restore_removed_source(&removed).unwrap();
    assert!(store.restore_removed_source(&removed).is_err());
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    right.last_used_at = Some(seen_at.into());
    assert_eq!(reopened.sources(), &[left, target, right]);
    assert!(
        reopened
            .ensure_source_refresh_current(&removed_fence)
            .is_err()
    );
    reopened
        .ensure_source_refresh_current(&neighbor_fence)
        .unwrap();
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn manual_catalog_and_explicit_credential_replacement_retire_both_kinds() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store.upsert_source(source("source-one")).unwrap();
    let (_, first) = store.source_refresh_scope("source-one").unwrap();
    store.invalidate_source_refresh("source-one").unwrap();
    assert!(store.ensure_source_refresh_current(&first).is_err());
    let (_, second) = store.source_refresh_scope("source-one").unwrap();
    let mut record = store.source("source-one").unwrap().clone();
    record.last_test_status = Some("manual".into());
    store.upsert_source(record).unwrap();
    assert!(store.ensure_source_refresh_current(&second).is_err());
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn duplicate_source_ids_do_not_commit_inventory_or_revisions() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store.upsert_source(source("source-one")).unwrap();
    let (_, first) = store.source_refresh_scope("source-one").unwrap();
    let duplicate = source("source-two");

    let error = store
        .replace_records(vec![duplicate.clone(), duplicate.clone()], Vec::new())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RecoveryRequired);
    assert!(store.source("source-two").is_none());
    store.ensure_source_refresh_current(&first).unwrap();

    store.upsert_source(duplicate).unwrap();
    let (_, second) = store.source_refresh_scope("source-two").unwrap();
    assert_eq!(second.revision(), first.revision() + 1);
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn duplicate_source_ids_cannot_mask_a_stale_saved_revision() {
    let root = temp_root();
    let store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .database
        .replace_state_json(&[
            (
                STATE_SOURCES,
                serialize_state(&[source("duplicate"), source("duplicate")]).unwrap(),
            ),
            (
                STATE_SOURCE_REVISIONS,
                r#"{"clock":2,"sources":{"duplicate":1,"stale":2}}"#.into(),
            ),
        ])
        .unwrap();
    drop(store);

    let error = LocalPoolStore::open(root.clone()).err().unwrap();
    assert_eq!(error.code, ErrorCode::RecoveryRequired);
    fs::remove_dir_all(root).unwrap();
}
