-- Setup, Models and Status can stay open without any user activity. Check the
-- same session, workspace and wallet on every read, without touching last_seen_at.
CREATE FUNCTION relay_hosted.customer_read_session(origin text, provider uuid, config_tag bytea, session_tag bytea)
    RETURNS SETOF relay_hosted.customer_sessions LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT ss.*
    FROM relay_hosted.customer_sessions ss
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=ss.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.configuration_revisions r ON r.id=relay_hosted.customer_access_scope(s) AND r.id=ss.scope_id
    JOIN relay_hosted.identity_providers p ON p.id=r.provider_id AND p.id=ss.provider_id
    JOIN relay_hosted.qualification_subjects q ON (q.scope_id,q.subject_digest,q.workspace_id)=(ss.scope_id,ss.subject_digest,ss.workspace_id)
    JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(p.id,q.subject_digest,ss.user_id)
    JOIN relay_hosted.users u ON u.id=e.user_id AND u.authorization_epoch=ss.user_epoch
    JOIN relay_hosted.wallets w ON w.workspace_id=ss.workspace_id
    WHERE ss.verifier=session_tag AND p.id=provider AND p.binding=config_tag
        AND u.disabled_at IS NULL AND e.revoked_at IS NULL AND r.expires_at>statement_timestamp()
        AND ss.expires_at>statement_timestamp() AND ss.last_seen_at>statement_timestamp()-interval '30 minutes'
$$;
REVOKE ALL ON FUNCTION relay_hosted.customer_read_session(text,uuid,bytea,bytea) FROM PUBLIC;

-- Keep the current projections, signatures and grants intact.
DO $migration$
DECLARE
    target regprocedure;
    original text;
    lookup text := 'relay_hosted.customer_account(origin,provider,binding,token)';
    first_read text := 'SELECT ss.* INTO actor';
    end_read text := 'IF NOT FOUND THEN RETURN NULL; END IF;';
BEGIN
    FOREACH target IN ARRAY ARRAY[
        'relay_hosted.customer_text_models(text,uuid,bytea,bytea)'::regprocedure,
        'relay_hosted.customer_model_status(text,uuid,bytea,bytea,integer)'::regprocedure
    ] LOOP
        original := pg_get_functiondef(target);
        IF array_length(string_to_array(original,lookup),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected customer catalog lookup in %',target;
        END IF;
        EXECUTE replace(original,lookup,'relay_hosted.customer_read_session(origin,provider,binding,token)');
    END LOOP;
    original := pg_get_functiondef('relay_hosted.customer_first_setup(text,uuid,bytea,bytea)'::regprocedure);
    IF strpos(original,first_read)=0 OR strpos(original,end_read)<=strpos(original,first_read) THEN
        RAISE EXCEPTION 'unexpected customer setup lookup';
    END IF;
    EXECUTE overlay(original PLACING
        'SELECT * INTO actor FROM relay_hosted.customer_read_session(origin,provider,config_tag,session_tag); '
        FROM strpos(original,first_read) FOR strpos(original,end_read)-strpos(original,first_read));
END $migration$;
