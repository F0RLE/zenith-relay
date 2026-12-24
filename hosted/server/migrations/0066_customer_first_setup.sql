-- This read can run while the customer is trying a different application.
-- Apply the customer_account session checks without extending last_seen_at.
CREATE FUNCTION relay_hosted.customer_first_setup(origin text, provider uuid, config_tag bytea, session_tag bytea)
    RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    actor relay_hosted.customer_sessions;
    enabled boolean;
    unfunded boolean;
    stage text;
    funding text := 'none';
    stamp timestamptz := statement_timestamp();
BEGIN
    SELECT ss.* INTO actor
    FROM relay_hosted.customer_sessions ss
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=ss.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.configuration_revisions r ON r.id=relay_hosted.customer_access_scope(s) AND r.id=ss.scope_id
    JOIN relay_hosted.identity_providers p ON p.id=r.provider_id AND p.id=ss.provider_id
    JOIN relay_hosted.qualification_subjects q ON (q.scope_id,q.subject_digest,q.workspace_id)=(ss.scope_id,ss.subject_digest,ss.workspace_id)
    JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(p.id,q.subject_digest,ss.user_id)
    JOIN relay_hosted.users u ON u.id=e.user_id AND u.authorization_epoch=ss.user_epoch
    WHERE ss.verifier=session_tag AND p.id=provider AND p.binding=config_tag
        AND u.disabled_at IS NULL AND e.revoked_at IS NULL AND r.expires_at>stamp
        AND ss.expires_at>stamp AND ss.last_seen_at>stamp-interval '30 minutes';
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT w.available_micro_usd=0 AND w.reserved_micro_usd=0 INTO unfunded
        FROM relay_hosted.wallets w WHERE w.workspace_id=actor.workspace_id;
    IF NOT FOUND THEN RETURN NULL; END IF;
    enabled:=relay_hosted.customer_effects_open(actor.scope_id) AND relay_hosted.customer_api_enabled(origin);
    IF enabled IS NOT TRUE THEN
        stage:='unavailable';
    ELSIF EXISTS (SELECT FROM relay_hosted.text_requests r
        WHERE r.workspace_id=actor.workspace_id AND r.execution='completed') THEN
        stage:='done';
    ELSE
        WITH usable AS MATERIALIZED (
            SELECT k.id,k.allowed_models FROM relay_hosted.customer_keys k
            WHERE (k.workspace_id,k.scope_id,k.user_epoch,k.installation_epoch)=
                (actor.workspace_id,actor.scope_id,actor.user_epoch,actor.installation_epoch)
                AND k.revoked_at IS NULL AND k.paused_at IS NULL AND k.expires_at>stamp
        )
        SELECT CASE
            WHEN NOT EXISTS (SELECT FROM usable) THEN 'key'
            WHEN EXISTS (SELECT FROM usable k JOIN relay_hosted.text_requests r ON r.key_id=k.id
                WHERE r.workspace_id=actor.workspace_id) THEN 'request'
            ELSE 'connect' END,
            CASE WHEN unfunded AND EXISTS (SELECT FROM usable) THEN (
                -- An empty catalog or a zero-cost option is not a reason to ask for payment.
                SELECT CASE WHEN bool_and(price.paid) THEN
                    CASE WHEN relay_hosted.local_checkout(origin) AND EXISTS (
                        SELECT FROM relay_hosted.checkout_methods WHERE disabled_at IS NULL
                    ) THEN 'top_up' ELSE 'balance' END
                ELSE 'none' END
                FROM (
                    SELECT l.model,greatest(l.input_rate,l.cached_rate,l.output_rate)>0 AS paid
                    FROM relay_hosted.customer_catalog_listings(origin,actor.workspace_id) l
                    UNION ALL
                    SELECT o.model,a.price_micro_usd>0 FROM relay_hosted.live_image_offers(origin,stamp) a
                    JOIN relay_hosted.text_offers o ON o.id=a.offer_id AND o.scope_id=actor.scope_id
                ) price WHERE EXISTS (SELECT FROM usable k WHERE k.allowed_models IS NULL OR price.model=ANY(k.allowed_models))
            ) ELSE 'none' END
        INTO stage,funding;
    END IF;
    RETURN jsonb_build_object('workspace_id',actor.workspace_id,'step',stage,'funding',funding);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.customer_first_setup(text,uuid,bytea,bytea) FROM PUBLIC;
