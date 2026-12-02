CREATE OR REPLACE FUNCTION relay_hosted.read_admin_overview(text, bytea) RETURNS text
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT a.mode FROM relay_hosted.active_owner_authority a
    WHERE a.public_origin=$1 AND (relay_hosted.owner_passkey_session($1,$2)).verifier IS NOT NULL
$$;

CREATE FUNCTION relay_hosted.owner_session_window(p_origin text, p_tag bytea, p_activity boolean) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    sess relay_hosted.admin_sessions;
    stamp timestamptz;
    idle_until timestamptz;
BEGIN
    IF p_activity THEN
        stamp:=clock_timestamp();
        -- Concurrent tabs can extend the same session, but at most one write per minute.
        UPDATE relay_hosted.admin_sessions s SET last_seen_at=stamp
        WHERE s.verifier=p_tag AND s.expires_at>stamp
            AND s.last_seen_at>stamp-interval '20 minutes'
            AND s.last_seen_at<=stamp-interval '1 minute'
            AND (relay_hosted.owner_passkey_session(p_origin,p_tag)).verifier=s.verifier;
    END IF;

    sess:=relay_hosted.owner_passkey_session(p_origin,p_tag);
    stamp:=clock_timestamp();
    idle_until:=sess.last_seen_at+interval '20 minutes';
    IF sess.verifier IS NULL OR idle_until<=stamp OR sess.expires_at<=stamp THEN RETURN NULL; END IF;
    RETURN jsonb_build_object(
        'service_mode',(SELECT a.mode FROM relay_hosted.active_owner_authority a WHERE a.public_origin=p_origin),
        'session_window',jsonb_build_object(
            'idle_remaining_ms',ceil(extract(epoch FROM idle_until-stamp)*1000)::bigint,
            'absolute_remaining_ms',ceil(extract(epoch FROM sess.expires_at-stamp)*1000)::bigint
        )
    );
END $$;

REVOKE ALL ON FUNCTION relay_hosted.owner_session_window(text,bytea,boolean) FROM PUBLIC;
