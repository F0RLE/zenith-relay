use super::*;
use std::time::Instant;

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
                    false,
                    RotationOperation::Text,
                    None,
                    Some(&selected.rotation_request),
                )
                .unwrap();
            let mut budget =
                RotationRequestBudget::default_for(selected.rotation_request.request_id);
            scheduler
                .begin_rotation_dispatch(reservation, &mut budget, now_ms)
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
