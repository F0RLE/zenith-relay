use super::*;
use std::time::Instant;

#[test]
#[ignore = "release timing, eight shared models; no provider or storage I/O"]
fn measure_shared_model_preview_and_statuses() {
    const SAMPLES: usize = 40;
    for size in [4, 16, 128, 512, 1_024] {
        let mut pool = PoolScheduler::new();
        for index in 0..size {
            let mut member = if index == 0 {
                oauth_candidate("a-unreported")
            } else {
                let mut member = oauth_candidate(&format!("b-{index:04}"));
                member.quota = CandidateQuota::Available(8_000);
                member.quota_updated_at_ms = Some(100);
                member
            };
            member
                .models
                .extend((1..8).map(|i| format!("shared-model-{i}")));
            pool.upsert(member);
        }
        pool.set_pool_routing(pool.migrated_pool_routing()).unwrap();
        // Keep the request path independent of the two full-snapshot walks.
        // Warm up each measurement once, outside the reported distribution.
        let mut selection = Vec::with_capacity(SAMPLES);
        let mut statuses = Vec::with_capacity(SAMPLES);
        let mut preview = Vec::with_capacity(SAMPLES);
        for i in 0..=SAMPLES {
            let start = Instant::now();
            let pick = select(&mut pool, &HashSet::new()).unwrap();
            let selected = start.elapsed();
            assert_eq!(pick.candidate_id, "a-unreported");
            if i > 0 {
                selection.push(selected.as_micros());
            }
        }
        for i in 0..=SAMPLES {
            let start = Instant::now();
            let rows = pool.clone().into_runtime_statuses(
                &CandidateScope::default(),
                |_| true,
                &WireApi::ALL_NATIVE,
                100,
            );
            let unranked = start.elapsed();
            assert_eq!(rows.len(), size);
            assert!(
                rows.iter()
                    .all(|row| row.available && row.selection_rank.is_none())
            );
            if i > 0 {
                statuses.push(unranked.as_micros());
            }
        }
        for i in 0..=SAMPLES {
            let start = Instant::now();
            let order = pool.runtime_order(100);
            let ranked = start.elapsed();
            assert_eq!(order[0].candidate_id, "a-unreported");
            assert_eq!(order.last().unwrap().selection_rank, Some(size - 1));
            if i > 0 {
                preview.push(ranked.as_micros());
            }
        }
        for (name, mut times) in [
            ("select", selection),
            ("statuses", statuses),
            ("order", preview),
        ] {
            times.sort_unstable();
            println!(
                "members={size} {name} p50_us={} p95_us={}",
                times[SAMPLES / 2 - 1],
                times[SAMPLES * 95 / 100 - 1]
            );
        }
    }
}

#[test]
fn sparse_lookup_tracks_edits_and_preserves_uncatalogued_native_images() {
    let mut scheduler = PoolScheduler::new();
    for index in 0..1_024 {
        let mut account = oauth_candidate(&format!("synthetic-{index:04}"));
        account.models = BTreeSet::from([format!("private-{index}")]);
        account.native_images = index == 37;
        scheduler.upsert(account);
    }
    let routes = |s: &PoolScheduler, model: &str| {
        s.candidates
            .for_model(model)
            .filter(|row| row.supports_model(model))
            .map(|row| row.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(scheduler.candidates.for_model("PRIVATE-37").count(), 1);
    assert_eq!(routes(&scheduler, "PRIVATE-37"), ["synthetic-0037"]);
    assert_eq!(routes(&scheduler, "gpt-image-new"), ["synthetic-0037"]);
    let mut changed = scheduler.candidates["synthetic-0037"].clone();
    changed.models = BTreeSet::from(["private-900".into()]);
    scheduler.upsert(changed);
    assert_eq!(scheduler.candidates.for_model("private-37").count(), 0);
    assert_eq!(
        routes(&scheduler, "private-900"),
        ["synthetic-0037", "synthetic-0900"]
    );
    scheduler.remove("synthetic-0037");
    assert_eq!(routes(&scheduler, "private-900"), ["synthetic-0900"]);
    assert!(routes(&scheduler, "gpt-image-new").is_empty());
}

#[test]
#[ignore = "synthetic pool timing; no provider or storage I/O"]
fn measure_large_pool_admission() {
    const SAMPLES: usize = 40;
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let model = "gpt-5";
    for members in [100, 500, 1_024] {
        let mut scheduler = PoolScheduler::new();
        for index in 0..members {
            let mut member = oauth_candidate(&format!("synthetic-{index:04}"));
            member.models.extend(
                [
                    "gpt-5-mini",
                    "gpt-5-nano",
                    "gpt-5.1",
                    "gpt-5.2",
                    "gpt-5.3",
                    "gpt-5.4",
                    "gpt-5.5",
                ]
                .map(str::to_owned),
            );
            scheduler.upsert(member);
        }
        scheduler
            .set_pool_routing(scheduler.migrated_pool_routing())
            .unwrap();
        let mut selection_us = Vec::with_capacity(SAMPLES);
        let mut dispatch_us = Vec::with_capacity(SAMPLES);
        for index in 0..(SAMPLES + 1) {
            let now_ms = 1_000 + index as u64;
            let started = Instant::now();
            let selected = scheduler
                .select(SelectionRequest {
                    model,
                    allowed_protocols: &[WireApi::Responses],
                    scope: &scope,
                    tried: &tried,
                    response_affinity_key: None,
                    prompt_affinity_key: None,
                    now_ms,
                })
                .unwrap();
            let selected_at = started.elapsed();
            let reservation = scheduler
                .reserve_request_with_operation(
                    &selected.candidate_id,
                    model,
                    now_ms,
                    RotationOperation::Text,
                    None,
                    Some(&selected.rotation_request),
                )
                .unwrap();
            let mut budget =
                RotationRequestBudget::default_for(selected.rotation_request.request_id);
            scheduler
                .begin_rotation_dispatch(reservation, &mut budget, now_ms, GenerationOnly)
                .unwrap();
            let dispatched_at = started.elapsed();
            scheduler
                .cancel_rotation(reservation, &budget, now_ms, true)
                .unwrap();
            assert!(scheduler.release_reservation(reservation));
            if index != 0 {
                selection_us.push(selected_at.as_micros());
                dispatch_us.push(dispatched_at.as_micros());
            }
        }
        selection_us.sort_unstable();
        dispatch_us.sort_unstable();
        let p95 = SAMPLES * 95 / 100 - 1;
        println!(
            "members={members} selection_p95_us={} dispatch_p95_us={}",
            selection_us[p95], dispatch_us[p95]
        );
    }
}
