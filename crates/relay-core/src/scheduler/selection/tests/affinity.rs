use super::*;

#[test]
fn prompt_affinity_follows_the_admitted_native_route_of_the_same_member() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("other"));
    scheduler.upsert(candidate("preferred"));
    let mut alias = candidate("preferred::chat");
    alias.source_id = "preferred".into();
    alias.protocol = WireApi::ChatCompletions;
    scheduler.upsert(alias);
    scheduler.set_native_route("preferred", true);
    scheduler.bind_prompt_affinity("cache:thread", "preferred::chat", 0);

    for protocols in [
        vec![WireApi::Responses, WireApi::ChatCompletions],
        vec![WireApi::Responses],
    ] {
        let selected = scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &protocols,
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: Some("cache:thread"),
                now_ms: 1,
            })
            .unwrap();
        assert_eq!(selected.candidate_id, "preferred");
        assert_eq!(
            selected.diagnostics.reason,
            SelectionReason::PromptCacheAffinity
        );
    }

    scheduler.bind_response_affinity("response", "preferred::chat", 0);
    assert!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: Some("response"),
                prompt_affinity_key: Some("cache:thread"),
                now_ms: 1,
            })
            .is_none()
    );
}

#[test]
fn remapped_prompt_affinity_cannot_restore_an_excluded_member() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("other"));
    scheduler.upsert(candidate("preferred"));
    let mut alias = candidate("preferred::chat");
    alias.source_id = "preferred".into();
    alias.protocol = WireApi::ChatCompletions;
    scheduler.upsert(alias);
    scheduler.bind_prompt_affinity("cache:thread", "preferred::chat", 0);
    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::from(["preferred".to_string()]),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 1,
        })
        .unwrap();
    assert_eq!(selected.candidate_id, "other");
}

#[test]
fn prompt_cache_affinity_does_not_keep_a_smaller_quota() {
    let mut scheduler = PoolScheduler::new();
    let mut cached = oauth_candidate("cached");
    cached.quota = CandidateQuota::Available(1_000);
    cached.quota_updated_at_ms = Some(1);
    scheduler.upsert(cached);
    let mut fullest = oauth_candidate("fullest");
    fullest.quota = CandidateQuota::Available(9_000);
    fullest.quota_updated_at_ms = Some(1);
    scheduler.upsert(fullest);
    assert!(scheduler.bind_prompt_affinity("cache:thread", "cached", 0));

    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 1,
        })
        .unwrap();

    assert_eq!(selected.candidate_id, "fullest");
    assert_eq!(selected.diagnostics.reason, SelectionReason::QuotaHeadroom);
}

#[test]
fn prompt_cache_affinity_breaks_an_equal_quota_tie() {
    let mut scheduler = PoolScheduler::new();
    let mut cached = oauth_candidate("cached");
    cached.quota = CandidateQuota::Available(9_000);
    cached.quota_updated_at_ms = Some(1);
    scheduler.upsert(cached);
    let mut other = oauth_candidate("other");
    other.quota = CandidateQuota::Available(9_000);
    other.quota_updated_at_ms = Some(1);
    scheduler.upsert(other);
    assert!(scheduler.bind_prompt_affinity("cache:thread", "cached", 0));

    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 1,
        })
        .unwrap();

    assert_eq!(selected.candidate_id, "cached");
    assert_eq!(
        selected.diagnostics.reason,
        SelectionReason::PromptCacheAffinity
    );
}
#[test]
fn successful_quota_rebalance_moves_prompt_affinity_to_the_warmed_member() {
    let mut scheduler = PoolScheduler::new();
    for (id, remaining) in [("owner", 1_000), ("next-a", 9_000), ("next-b", 9_000)] {
        let mut member = oauth_candidate(id);
        member.quota = CandidateQuota::Available(remaining);
        member.quota_updated_at_ms = Some(100);
        scheduler.upsert(member);
    }
    assert!(scheduler.bind_prompt_affinity("cache:thread", "owner", 100));
    let select = |scheduler: &mut PoolScheduler, now_ms| {
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: Some("cache:thread"),
                now_ms,
            })
            .unwrap()
    };
    let rebalanced = select(&mut scheduler, 101);
    assert_ne!(rebalanced.candidate_id, "owner");
    assert_eq!(
        rebalanced.diagnostics.reason,
        SelectionReason::QuotaHeadroom
    );
    assert!(scheduler.bind_prompt_affinity_sticky("cache:thread", &rebalanced.candidate_id, 102));

    // A late response from the previous owner must not undo the rebalance.
    assert!(!scheduler.bind_prompt_affinity_sticky("cache:thread", "owner", 103));
    assert_eq!(
        scheduler.prompt_affinity.get("cache:thread", 104),
        Some(rebalanced.candidate_id.as_str())
    );
    let next = select(&mut scheduler, 104);
    assert_eq!(next.candidate_id, rebalanced.candidate_id);
    // The lower-quota member is still filtered out, so resource headroom
    // remains the diagnostic even though affinity chooses between the leaders.
    assert_eq!(next.diagnostics.reason, SelectionReason::QuotaHeadroom);
}

#[test]
fn quota_refresh_during_a_request_keeps_the_recovered_prompt_owner() {
    let mut scheduler = PoolScheduler::new();
    for (id, remaining) in [("owner", 400), ("alternative", 8_000)] {
        let mut member = oauth_candidate(id);
        member.quota = CandidateQuota::Available(remaining);
        member.quota_updated_at_ms = Some(100);
        scheduler.upsert(member);
    }
    assert!(scheduler.bind_prompt_affinity("cache:thread", "owner", 100));
    let selection = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 101,
        })
        .unwrap();
    assert_eq!(selection.candidate_id, "alternative");

    let owner = scheduler.candidates.get_mut("owner").unwrap();
    owner.quota = CandidateQuota::Available(9_000);
    owner.quota_updated_at_ms = Some(102);

    assert!(!scheduler.bind_prompt_affinity_sticky("cache:thread", "alternative", 103));
    assert_eq!(
        scheduler.prompt_affinity.get("cache:thread", 103),
        Some("owner")
    );
}

#[test]
fn slight_parallel_load_keeps_prompt_affinity_and_its_diagnostics() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("owner"));
    scheduler.upsert(oauth_candidate("other"));
    assert!(scheduler.bind_prompt_affinity("cache:thread", "owner", 100));
    let lease = scheduler
        .reserve_request("owner", "gpt-5", 100, false)
        .unwrap();
    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 101,
        })
        .unwrap();

    assert_eq!(selected.candidate_id, "owner");
    assert!(!selected.response_affinity_hit);
    assert_eq!(
        selected.diagnostics.reason,
        SelectionReason::PromptCacheAffinity
    );
    scheduler.release_reservation(lease);
}

#[test]
fn successful_load_spillover_keeps_healthy_prompt_owner_despite_quota_gap() {
    let mut scheduler = PoolScheduler::new();
    for (id, remaining) in [("owner", 4_600), ("spillover", 8_000)] {
        let mut member = oauth_candidate(id);
        member.quota = CandidateQuota::Available(remaining);
        member.quota_updated_at_ms = Some(100);
        scheduler.upsert(member);
    }
    assert!(scheduler.bind_prompt_affinity("cache:thread", "owner", 100));
    let lease = scheduler
        .reserve_request("owner", "gpt-5", 100, false)
        .unwrap();
    // A larger load gap still spills over; a single extra request may retain
    // the warm owner without changing durable ownership after a real spill.
    let second_lease = scheduler
        .reserve_request("owner", "gpt-5", 100, false)
        .unwrap();
    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 101,
        })
        .unwrap();
    assert_eq!(selected.candidate_id, "spillover");
    assert!(!scheduler.bind_prompt_affinity_sticky("cache:thread", "spillover", 102));
    scheduler.release_reservation(lease);
    scheduler.release_reservation(second_lease);
    assert_eq!(
        scheduler.prompt_affinity.get("cache:thread", 103),
        Some("owner")
    );
    let continued = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("cache:thread"),
            now_ms: 103,
        })
        .unwrap();
    assert_eq!(continued.candidate_id, "owner");
}

#[test]
fn sticky_prompt_affinity_does_not_rebind_to_spillover_candidate() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("owner"));
    scheduler.upsert(oauth_candidate("spillover"));
    assert!(scheduler.bind_prompt_affinity("session:thread", "owner", 0));

    assert!(!scheduler.bind_prompt_affinity_sticky("session:thread", "spillover", 1));
    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &HashSet::new(),
            response_affinity_key: None,
            prompt_affinity_key: Some("session:thread"),
            now_ms: 2,
        })
        .unwrap();
    assert_eq!(selected.candidate_id, "owner");

    scheduler.remove("owner");
    assert!(scheduler.bind_prompt_affinity_sticky("session:thread", "spillover", 3));
    assert_eq!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: Some("session:thread"),
                now_ms: 4,
            })
            .unwrap()
            .candidate_id,
        "spillover"
    );
}

#[test]
fn late_prompt_spillover_stays_warm_without_replacing_a_newer_lower_quota_owner() {
    let mut scheduler = PoolScheduler::new();
    for (id, remaining) in [("new-owner", 4_000), ("late-owner", 9_000)] {
        let mut member = oauth_candidate(id);
        member.quota = CandidateQuota::Available(remaining);
        member.quota_updated_at_ms = Some(100);
        scheduler.upsert(member);
    }
    assert!(scheduler.bind_prompt_affinity("session:late", "new-owner", 100));
    let before = scheduler.prompt_affinity_snapshot("session:late", 100);
    scheduler.remember_prompt_affinity_spillover("session:late", "late-owner", 101);
    assert_eq!(
        scheduler.prompt_affinity_snapshot("session:late", 101),
        before
    );
    assert_eq!(
        scheduler.prompt_affinity.alternatives("session:late", 101),
        vec!["late-owner"]
    );
}
#[test]
fn response_affinity_is_mandatory() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("creator"));
    let mut fallback = candidate("fallback");
    fallback.priority = 10;
    scheduler.upsert(fallback);
    assert!(scheduler.bind_response_affinity("response", "creator", 0));

    let scope = CandidateScope::default();
    let empty = HashSet::new();
    let selection = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &empty,
            response_affinity_key: Some("response"),
            prompt_affinity_key: None,
            now_ms: 1,
        })
        .unwrap();
    assert_eq!(selection.candidate_id, "creator");
    assert!(selection.response_affinity_hit);
    assert_eq!(
        selection.diagnostics.reason,
        SelectionReason::ResponseAffinity
    );

    scheduler.set_cooldown("creator", "gpt-5", 10);
    assert_eq!(
        scheduler.select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &empty,
            response_affinity_key: Some("response"),
            prompt_affinity_key: None,
            now_ms: 1,
        }),
        None,
        "a continuation cannot move to a candidate that did not create the response"
    );
}
#[test]
fn response_affinity_owner_outside_key_scope_can_be_reset_for_fallback() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("owner"));
    let mut fallback = candidate("fallback");
    fallback.priority = 10;
    scheduler.upsert(fallback);
    assert!(scheduler.bind_response_affinity("response", "owner", 0));

    let scope = CandidateScope {
        source_ids: Some(BTreeSet::from(["fallback".to_string()])),
        ..CandidateScope::default()
    };
    assert_eq!(
        scheduler.response_affinity_owner_supports_route(
            "response",
            "gpt-5",
            &[WireApi::Responses],
            &scope,
            1,
        ),
        Some(false),
        "a removed pool member must not keep an opaque response pinned forever"
    );
    assert_eq!(
        scheduler.response_affinity_owner_supports_model(
            "response",
            "gpt-5",
            &[WireApi::Responses],
            1,
        ),
        Some(true),
        "a scope change alone is not a model switch"
    );
    for (model, protocol) in [
        ("unsupported-model", WireApi::Responses),
        ("gpt-5", WireApi::Gemini),
    ] {
        assert_eq!(
            scheduler.response_affinity_owner_supports_model("response", model, &[protocol], 1),
            Some(false)
        );
    }

    // Affinity selection remains mandatory until the caller resets the
    // opaque continuation, preserving the safety rule for a still-configured
    // owner while allowing the request layer to make the membership change
    // explicit before choosing the fallback.
    assert!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &scope,
                tried: &HashSet::new(),
                response_affinity_key: Some("response"),
                prompt_affinity_key: None,
                now_ms: 1,
            })
            .is_none()
    );
    assert!(scheduler.invalidate_response_affinity("response"));
    assert_eq!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &scope,
                tried: &HashSet::new(),
                response_affinity_key: Some("response"),
                prompt_affinity_key: None,
                now_ms: 1,
            })
            .unwrap()
            .candidate_id,
        "fallback"
    );
}
#[test]
fn soft_affinity_releases_an_excluded_or_temporarily_unavailable_owner() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("owner"));
    scheduler.upsert(candidate("fallback"));
    assert!(scheduler.bind_response_affinity("response", "owner", 0));

    let scope = CandidateScope::default();
    assert_eq!(
        scheduler.response_affinity_owner_supports_route(
            "response",
            "gpt-5",
            &[WireApi::Responses],
            &scope,
            1,
        ),
        Some(true)
    );
    let empty = HashSet::new();
    assert!(!scheduler.soft_response_affinity_is_unroutable(
        "response",
        "gpt-5",
        &[WireApi::Responses],
        &scope,
        &empty,
        1,
    ));
    assert!(scheduler.soft_response_affinity_is_unroutable(
        "response",
        "gpt-5",
        &[WireApi::Responses],
        &scope,
        &HashSet::from(["owner".to_string()]),
        1,
    ));

    assert!(scheduler.set_candidate_health("owner", CandidateHealth::ReauthRequired));
    assert_eq!(
        scheduler.response_affinity_owner_supports_route(
            "response",
            "gpt-5",
            &[WireApi::Responses],
            &scope,
            1,
        ),
        Some(true),
        "reauth is a temporary availability state, not a route-shape change"
    );
    assert!(scheduler.soft_response_affinity_is_unroutable(
        "response",
        "gpt-5",
        &[WireApi::Responses],
        &scope,
        &empty,
        1,
    ));
}
#[test]
fn removed_candidate_keeps_response_owner_only_until_a_replacement_id_is_upserted() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("owner"));
    scheduler.upsert(candidate("fallback"));
    assert!(scheduler.bind_response_affinity("response", "owner", 0));

    assert!(scheduler.remove("owner").is_some());
    assert_eq!(
        scheduler.response_affinity_candidate("response", 1),
        Some("owner".into())
    );
    let scope = CandidateScope::default();
    assert_eq!(
        scheduler.response_affinity_owner_supports_route(
            "response",
            "gpt-5",
            &[WireApi::Responses],
            &scope,
            1,
        ),
        None,
        "a retained binding without a live candidate is not a known mismatch"
    );
    assert!(!scheduler.soft_response_affinity_is_unroutable(
        "response",
        "gpt-5",
        &[WireApi::Responses],
        &scope,
        &HashSet::new(),
        1,
    ));
    assert!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &scope,
                tried: &HashSet::new(),
                response_affinity_key: Some("response"),
                prompt_affinity_key: None,
                now_ms: 1,
            })
            .is_none()
    );

    scheduler.upsert(candidate("owner"));
    assert_eq!(scheduler.response_affinity_candidate("response", 1), None);
}

#[test]
fn replacement_registration_does_not_inherit_the_active_members_conversation() {
    for drain in [true, false] {
        let mut scheduler = PoolScheduler::new();
        let owner = candidate("owner");
        scheduler.upsert(owner.clone());
        let slot = scheduler
            .reserve_request("owner", "gpt-5", 0, false)
            .unwrap();
        assert!(scheduler.bind_response_affinity("response", "owner", 0));
        assert!(scheduler.bind_prompt_affinity("prompt", "owner", 0));
        let mut replacement = owner;
        if drain {
            scheduler.remove("owner").unwrap();
            assert!(scheduler.candidate("owner").is_some(), "still draining");
            assert!(scheduler.has_response_affinity("response", 1));
        } else {
            replacement.source_id = "different-source".into();
        }
        scheduler.upsert(replacement);
        assert!(!scheduler.has_response_affinity("response", 2));
        assert!(scheduler.prompt_affinity_binding("prompt", 2).is_none());
        assert!(scheduler.release_reservation(slot));
        assert!(scheduler.candidate("owner").is_some());
    }
}

#[test]
fn invalidated_response_affinity_allows_retry_on_another_candidate() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("owner"));
    let mut fallback = candidate("fallback");
    fallback.priority = 10;
    scheduler.upsert(fallback);
    assert!(scheduler.bind_response_affinity("response", "owner", 0));
    scheduler.set_cooldown("owner", "gpt-5", 10);

    // Retryable provider failures invalidate the owner binding before the
    // next selection. The tried set then excludes the cooled owner and lets
    // the scheduler use the next eligible candidate.
    assert!(scheduler.invalidate_response_affinity("response"));
    let tried = HashSet::from(["owner".to_string()]);
    let selection = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &CandidateScope::default(),
            tried: &tried,
            response_affinity_key: Some("response"),
            prompt_affinity_key: None,
            now_ms: 1,
        })
        .unwrap();
    assert_eq!(selection.candidate_id, "fallback");
    assert!(!selection.response_affinity_hit);
}
#[test]
fn affinity_retry_time_uses_only_the_response_owner() {
    let mut scheduler = PoolScheduler::new();
    let mut owner = candidate("owner");
    owner.cooldowns.insert("gpt-5".into(), 300);
    scheduler.upsert(owner);
    let mut other = candidate("other");
    other.cooldowns.insert("gpt-5".into(), 200);
    scheduler.upsert(other);
    assert!(scheduler.bind_response_affinity("response", "owner", 100));

    let scope = CandidateScope::default();
    assert_eq!(
        scheduler.earliest_retry_at(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &HashSet::new(),
            response_affinity_key: Some("response"),
            prompt_affinity_key: None,
            now_ms: 100,
        }),
        Some(300)
    );
}
