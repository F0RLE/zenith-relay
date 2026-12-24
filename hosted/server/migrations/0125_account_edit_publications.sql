-- Model access and the active customer tariff have independent revisions.
-- Use the same locks as roster publication and activation, then read a new
-- snapshot. A quote obtained before the wait cannot authorize a newer tariff.
CREATE FUNCTION relay_hosted.account_edit_publications(origin text, tag bytea, lock_models text[])
    RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE ctl relay_hosted.service_control; requested text; visible jsonb;
BEGIN
    IF cardinality(lock_models)>128 OR (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL
        THEN RETURN NULL; END IF;
    SELECT c.* INTO ctl FROM relay_hosted.service_control c
        JOIN relay_hosted.installations i ON i.id=c.installation_id
        WHERE i.public_origin=origin AND c.mode='qualification';
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF cardinality(lock_models)>0 THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('local-rotation:'||ctl.qualification_scope_ref::text,0));
        PERFORM pg_advisory_xact_lock_shared(98653249,1);
        PERFORM pg_advisory_xact_lock(hashtextextended('local-inventory:'||ctl.qualification_scope_ref::text,0));
        FOR requested IN SELECT DISTINCT m COLLATE "C" FROM unnest(lock_models) m ORDER BY 1 LOOP
            PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
        END LOOP;
    END IF;
    visible:=relay_hosted.local_account_pool_models(origin,tag);
    IF visible IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(entry || jsonb_build_object('tariff',head.revision)), '[]'::jsonb)
        FROM jsonb_array_elements(visible) entry
        CROSS JOIN LATERAL (
            SELECT r.revision,r.enabled FROM relay_hosted.text_publication_revisions r
            WHERE r.installation_id=ctl.installation_id AND r.model=entry->>'model'
            ORDER BY r.revision DESC LIMIT 1
        ) head WHERE head.enabled);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.account_edit_publications(text,bytea,text[]) FROM PUBLIC;
