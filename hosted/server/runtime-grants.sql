REVOKE EXECUTE ON FUNCTION relay_hosted.customer_request_history(text,uuid,bytea,bytea,text,integer,uuid,uuid),
    relay_hosted.quote_checkout_terms(text,uuid,bytea,bytea,uuid,bigint) FROM :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_login_context(text),
    relay_hosted.owner_verifier(text,uuid,bytea,bigint,bigint),
    relay_hosted.complete_first_owner_login(text,bytea,bytea),
    relay_hosted.complete_owner_passkey_login(text,uuid,bytea,bigint,bigint,bigint,bigint,bigint,bigint,boolean,boolean,bytea),
    relay_hosted.read_admin_overview(text,bytea),relay_hosted.owner_usage_overview(text,bytea,integer,text),
    relay_hosted.owner_session_active(text,bytea),relay_hosted.owner_session_window(text,bytea,boolean),
    relay_hosted.owner_request_page(text,bytea,integer,bigint,bigint,relay_hosted.owner_request_filter,uuid,boolean),
    relay_hosted.owner_request_detail(text,bytea,uuid),
    relay_hosted.prune_request_diagnostics(),
    relay_hosted.end_admin_session(bytea) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_passkeys(text,bytea),relay_hosted.owner_passkey_context(text,bytea),
    relay_hosted.change_owner_passkey(text,bytea,uuid,bigint,uuid,bytea,jsonb,text) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_action_context(text,bytea),
    relay_hosted.issue_owner_action(text,bytea,uuid,uuid,bigint,uuid,bigint,text,uuid) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_totp_settings(text,bytea),relay_hosted.claim_owner_totp_check(text,uuid,uuid),
    relay_hosted.finish_owner_totp_login(text,uuid,bytea,uuid,bigint,bigint,bigint,uuid,bigint,bigint,bytea),
    relay_hosted.change_owner_totp(text,bytea,uuid,uuid,uuid,bytea,bigint,uuid,bigint)
    TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_identity_login_context(text,text,bytea),
    relay_hosted.owner_identity_links_for_session(text,bytea),
    relay_hosted.complete_owner_identity_login(text,uuid,uuid,bytea,bytea,bigint,bigint,bigint,bigint),
    relay_hosted.change_owner_identity_link(text,bytea,uuid,text,bytea,bytea,uuid,bigint)
    TO :"runtime_role";
GRANT EXECUTE ON FUNCTION
    relay_hosted.change_source_serving(text,bytea,uuid,uuid,bigint,text,bytea,bigint,bigint,boolean,boolean,bigint,boolean),
    relay_hosted.owner_member_models(text,bytea,uuid),
    relay_hosted.change_member_models(text,bytea,uuid,uuid,uuid,bigint,bigint,jsonb),
    relay_hosted.owner_pool_rotation(text,bytea),
    relay_hosted.change_pool_rotation(text,bytea,uuid,uuid,text,text,uuid[])
    TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_operations_status(text,bytea),
    relay_hosted.owner_operations_events(text,bytea,bigint),
    relay_hosted.owner_readiness_facts(text,bytea,uuid,bytea),
    relay_hosted.observe_projection_cleanup(boolean,boolean,boolean,boolean,boolean,boolean),
    relay_hosted.monitor_cleanup_jobs() TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_diagnostic_captures(text,bytea,uuid),
    relay_hosted.start_diagnostic_capture(text,bytea,uuid,uuid,relay_hosted.capture_reason,integer,integer,integer,integer,integer,
        bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.stop_diagnostic_capture(text,bytea,uuid),
    relay_hosted.sweep_diagnostic_capture(),relay_hosted.prune_diagnostic_captures(),
    relay_hosted.prune_capture_events(),relay_hosted.reset_owner_browser_sessions(text) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.customer_login_context(text,uuid,bytea,bigint,bigint,boolean),
    relay_hosted.customer_binding_matches(uuid,text,text,bytea),
    relay_hosted.finish_customer_login(text,uuid,text,text,bytea,bytea,bigint,bigint,bytea,uuid,boolean,uuid,integer,bytea),
    relay_hosted.complete_customer_proof(text,uuid,text,text,bytea,bytea,text,bigint,bigint,bytea,uuid,boolean,uuid,integer,bytea),
    relay_hosted.read_customer_login_methods(text,uuid,bytea,bytea),
    relay_hosted.link_customer_login_method(text,uuid,bytea,bytea,text,bytea,bigint,bigint),
    relay_hosted.read_customer_referrals(text,uuid,bytea,bytea,integer),
    relay_hosted.redeem_customer_referral(text,uuid,bytea,bytea,uuid,bigint,text,bigint,bigint),
    relay_hosted.owner_referrals(text,bytea),
    relay_hosted.change_owner_referrals(text,bytea,uuid,text,uuid,text,bigint,uuid,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.customer_totp_status(text,uuid,bytea,bytea),
    relay_hosted.prepare_customer_totp(text,uuid,bytea,bytea,uuid,bytea,bytea),
    relay_hosted.claim_customer_totp_change(text,uuid,bytea,bytea,boolean),
    relay_hosted.apply_customer_totp_change(text,uuid,bytea,bytea,uuid,boolean,bigint,bytea),
    relay_hosted.claim_customer_totp_login(text,bytea,uuid),
    relay_hosted.complete_customer_totp_login(text,bytea,uuid,bytea,uuid,bigint,bytea),
    relay_hosted.customer_account(text,uuid,bytea,bytea),relay_hosted.end_customer_session(bytea),
    relay_hosted.read_customer_sessions(text,uuid,bytea,bytea),relay_hosted.revoke_customer_session(text,uuid,bytea,bytea,uuid),
    relay_hosted.owner_service_view(text,bytea),
    relay_hosted.transition_customer_scope(text,bytea,uuid,bigint,text,text,uuid[],uuid,bytea,
        bytea,bigint,bigint,boolean,boolean,bigint) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.read_customer_keys(text,uuid,bytea,bytea,uuid,uuid),
    relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea),
    relay_hosted.revoke_customer_key(text,uuid,bytea,bytea,uuid),
    relay_hosted.set_customer_key_paused(text,uuid,bytea,bytea,uuid,boolean) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_customer_case(text,bytea,uuid),
    relay_hosted.change_customer_access(text,bytea,uuid,uuid,bigint,text,text,bytea,bigint,bigint,boolean,boolean,bigint)
    TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.customer_history(text,uuid,bytea,bytea,text,integer,uuid,uuid) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.customer_checkout_methods(text,uuid,bytea,bytea),
    relay_hosted.quote_checkout(text,uuid,bytea,bytea,uuid,bigint),
    relay_hosted.confirm_checkout(text,uuid,bytea,bytea,uuid,uuid),
    relay_hosted.customer_checkout_history(text,uuid,bytea,bytea,uuid,uuid,uuid),
    relay_hosted.customer_checkout_resume(text,uuid,bytea,bytea,uuid,uuid,boolean),
    relay_hosted.prune_checkout_quotes(),relay_hosted.prune_checkout_resume_checks() TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_checkout_builder(text,bytea),
    relay_hosted.change_checkout_builder(text,bytea,uuid,bigint,text,jsonb,uuid,
        bytea,bigint,bigint,boolean,boolean,bigint) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.customer_wallet(text,uuid,bytea,bytea),
    relay_hosted.customer_account_snapshot(text,uuid,bytea,bytea),
    relay_hosted.set_customer_display_name(text,uuid,bytea,bytea,text),
    relay_hosted.request_payment_refund(text,uuid,bytea,bytea,uuid,uuid,bigint),
    relay_hosted.owner_refund_cases(text,bytea,uuid,uuid),
    relay_hosted.review_payment_refund(text,bytea,uuid,uuid,text,text,
        bytea,bigint,bigint,boolean,boolean,bigint) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.customer_model_status(text,uuid,bytea,bytea,integer),
    relay_hosted.prune_model_status_completions(),relay_hosted.prune_model_status_observations() TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_service_notices(text,bytea),
    relay_hosted.change_service_notice(text,bytea,uuid,uuid,integer,text,text,text),
    relay_hosted.customer_service_notices(text,uuid,bytea,bytea),
    relay_hosted.read_service_notices(text,uuid,bytea,bytea,uuid[]),
    relay_hosted.prune_service_notices() TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.start_usage_report(text,uuid,bytea,bytea,integer),
    relay_hosted.read_usage_report(text,uuid,bytea,bytea,uuid,relay_hosted.usage_filter,uuid,uuid,text),
    relay_hosted.prune_usage_reports() TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_text_rules(text,bytea),
    relay_hosted.owner_pool_activity(text,bytea),
    relay_hosted.owner_model_display_order(text,bytea),
    relay_hosted.change_model_display_order(text,bytea,text,text[]),
    relay_hosted.change_text_rule(text,bytea,uuid,uuid,bigint,text,jsonb,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.publish_text_price_batch(text,bytea,jsonb),
    relay_hosted.owner_text_price_inputs(text,bytea,uuid,boolean),
    relay_hosted.owner_text_tariff_templates(text,bytea,uuid),
    relay_hosted.change_text_tariff_template(text,bytea,uuid,text,text,bigint,jsonb),
    relay_hosted.owner_text_supply(text,bytea,uuid),
    relay_hosted.change_text_supply_policy(text,bytea,uuid,uuid,bigint,text,uuid[]),
    relay_hosted.customer_text_models(text,uuid,bytea,bytea) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.public_text_models(text), relay_hosted.public_text_models(text, boolean) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.public_landing_activity(text) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_model_publications(text,bytea),
    relay_hosted.change_model_publication_plan(text,bytea,uuid,text,bigint,text,uuid,bigint,jsonb,text,uuid,bigint,boolean),
    relay_hosted.due_model_publications(text),relay_hosted.apply_model_publication(text,uuid) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_connections(text,bytea,uuid) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_connections(text,bytea,uuid,text) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.approve_web_source(text,bytea,uuid,text,text,text[],boolean,bytea,bytea),
    relay_hosted.web_source_receipt(text,bytea,uuid),
    relay_hosted.cancel_web_source(text,bytea,uuid),
    relay_hosted.prune_web_source_intakes() TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.approve_web_model_check(text,bytea,uuid,uuid,bigint,jsonb),
    relay_hosted.owner_web_model_check(text,bytea,uuid,uuid) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_purchase_limit(text,bytea,uuid),
    relay_hosted.change_purchase_limit(text,bytea,uuid,uuid,bigint,bigint) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION relay_hosted.owner_devices(text,bytea),
    relay_hosted.change_device(text,bytea,uuid,uuid,bigint,text,text,bytea,text[],boolean,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.device_connections(text,uuid,uuid,bytea,uuid),
    relay_hosted.device_access(text,uuid,uuid,bytea),
    relay_hosted.device_overview(text,uuid,uuid,bytea,integer),
    relay_hosted.device_overview_metrics(text,uuid,uuid,bytea,integer),
    relay_hosted.device_overview_series(text,uuid,uuid,bytea,integer),
    relay_hosted.device_usage(text,uuid,uuid,bytea,integer,text,text,bigint,uuid),
    relay_hosted.device_pool_connections(text,uuid,uuid,bytea,uuid),
    relay_hosted.prepare_desktop_pool_review(text,uuid,uuid,bytea,uuid,text,text),
    relay_hosted.owner_desktop_pool_review(text,bytea,uuid),
    relay_hosted.apply_desktop_pool_review(text,bytea,uuid,bytea,bigint,bigint,boolean,boolean,bigint) TO :"runtime_role";
GRANT EXECUTE ON FUNCTION
    relay_hosted.review_source_copy(text,bytea,uuid,uuid,uuid,uuid,jsonb,bytea,bytea,bigint,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.cancel_source_copy(text,bytea,uuid,uuid,uuid,uuid,jsonb,bytea,bytea,bigint)
    TO :"runtime_role";
