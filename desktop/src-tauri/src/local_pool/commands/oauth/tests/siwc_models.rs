use super::*;

#[test]
fn siwc_reauthorization_keeps_an_empty_catalog_through_both_settings_merges() {
    let mut current = account("account_siwc", "synthetic-account", "old-refresh");
    current.oauth_client_kind = Some(OAuthClientKind::Siwc);
    current.discovered_models = Some(vec!["gpt-old".into()]);
    current.account.in_pool = true;
    current.account.enabled = false;
    current.allowed_models = vec!["gpt-old".into()];
    let mut updated = account("account_siwc", "synthetic-account", "new-refresh");
    updated.oauth_client_kind = Some(OAuthClientKind::Siwc);
    preserve_existing_settings(&mut updated, &current);

    current.discovered_models = Some(vec!["gpt-newer".into()]);
    preserve_existing_settings(&mut updated, &current);
    apply_sign_in_catalog(
        &mut updated,
        Some(&current),
        OAuthClientKind::Siwc,
        Ok(Vec::new()),
    );

    assert_eq!(updated.models, current.models);
    assert_eq!(updated.discovered_models, Some(Vec::new()));
    assert_eq!(updated.pool_models(false).count(), 0);
    assert_eq!(updated.allowed_models, current.allowed_models);
    assert_eq!(updated.account.in_pool, current.account.in_pool);
    assert_eq!(updated.account.enabled, current.account.enabled);
    assert_eq!(updated.account.auth_state, AccountAuthState::Active);
}

#[test]
fn failed_siwc_reauthorization_keeps_the_latest_catalog_even_if_it_is_empty() {
    for latest in [Vec::new(), vec!["gpt-latest".into()]] {
        let mut previous = account("account_siwc", "synthetic-account", "old-refresh");
        previous.discovered_models = Some(vec!["gpt-stale".into()]);
        let mut updated = account("account_siwc", "synthetic-account", "new-refresh");
        preserve_existing_settings(&mut updated, &previous);
        previous.discovered_models = Some(latest.clone());
        preserve_existing_settings(&mut updated, &previous);
        apply_sign_in_catalog(
            &mut updated,
            Some(&previous),
            OAuthClientKind::Siwc,
            Err(ModelDiscoveryFailure {
                code: ModelDiscoveryFailureCode::Transport,
                retryable: true,
                retry_after_ms: None,
                http_status: None,
            }),
        );
        assert_eq!(updated.models, previous.models);
        assert_eq!(updated.discovered_models, Some(latest));
        assert_eq!(
            updated.account.last_error_code.as_deref(),
            Some("models_transport")
        );
    }
}

#[test]
fn siwc_reauthorization_preserves_a_reduced_fresh_catalog_over_the_saved_baseline() {
    let mut current = account("account_siwc", "synthetic-account", "old-refresh");
    current.discovered_models = Some(vec!["gpt-first".into(), "gpt-second".into()]);
    let mut updated = account("account_siwc", "synthetic-account", "new-refresh");
    apply_sign_in_catalog(
        &mut updated,
        Some(&current),
        OAuthClientKind::Siwc,
        Ok(vec!["gpt-second".into()]),
    );
    assert_eq!(updated.models, current.models);
    assert_eq!(updated.effective_models(), ["gpt-second"]);
}
