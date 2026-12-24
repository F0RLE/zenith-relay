ALTER TABLE relay_hosted.admin_sessions ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE;
ALTER TABLE relay_hosted.admin_sessions ADD COLUMN device jsonb;
ALTER TABLE relay_hosted.customer_sessions ADD COLUMN device jsonb;

CREATE FUNCTION relay_hosted.record_profile_device(p_tag bytea,p_owner boolean,p_device jsonb)
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF octet_length(p_tag)<>32 OR jsonb_typeof(p_device)<>'object' OR octet_length(p_device::text)>512 THEN RETURN; END IF;
    IF p_owner THEN
        UPDATE relay_hosted.admin_sessions SET device=p_device WHERE verifier=p_tag AND device IS NULL;
    ELSE
        UPDATE relay_hosted.customer_sessions SET device=p_device WHERE verifier=p_tag AND device IS NULL;
    END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_profile_device(bytea,boolean,jsonb) FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_profile_sessions(p_origin text,p_tag bytea,p_realm uuid,p_binding bytea,p_local bytea,
    p_current_customer bytea)
    RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',s.id,'scope',s.scope,'current',s.current_session,'device',s.device,
        'created_ms',floor(extract(epoch FROM s.created_at)*1000)::bigint,
        'active_ms',floor(extract(epoch FROM s.last_seen_at)*1000)::bigint
    ) ORDER BY s.current_session DESC,s.last_seen_at DESC,s.id DESC) FROM (
        SELECT b.id,'owner' AS scope,b.verifier=p_tag AS current_session,b.device,b.created_at,b.last_seen_at
        FROM relay_hosted.admin_sessions b
        WHERE (b.user_id,b.installation_epoch,b.user_epoch)=(a.user_id,a.installation_epoch,a.user_epoch)
            AND b.expires_at>statement_timestamp() AND b.last_seen_at>statement_timestamp()-interval '20 minutes'
            AND relay_hosted.owner_session_source(b.user_id,b.credential_id,b.identity_link_id)
        UNION ALL
        SELECT b.id,'customer',coalesce(b.verifier=p_current_customer,false),b.device,b.created_at,b.last_seen_at
        FROM relay_hosted.customer_sessions b
        JOIN relay_hosted.users u ON u.id=b.user_id
        JOIN relay_hosted.installations i ON i.public_origin=p_origin
        JOIN relay_hosted.service_control ctl ON ctl.installation_id=i.id
        WHERE b.user_id=relay_hosted.owner_profile_person(a.user_id,p_realm,p_binding,p_local)
            AND b.provider_id=p_realm AND b.scope_id=relay_hosted.customer_access_scope(ctl)
            AND (b.installation_epoch,b.user_epoch)=(i.authorization_epoch,u.authorization_epoch)
            AND b.expires_at>statement_timestamp() AND b.last_seen_at>statement_timestamp()-interval '30 minutes'
    ) s), '[]'::jsonb)
    FROM relay_hosted.owner_passkey_session(p_origin,p_tag) a
    WHERE a.verifier IS NOT NULL
$$;
REVOKE ALL ON FUNCTION relay_hosted.owner_profile_sessions(text,bytea,uuid,bytea,bytea,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.end_profile_session(p_origin text,p_tag bytea,p_realm uuid,p_binding bytea,p_local bytea,
    p_current_customer bytea,p_id uuid,p_owner boolean) RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE a relay_hosted.admin_sessions;
BEGIN
    PERFORM relay_hosted.lock_owner_authentication(p_origin);
    a:=relay_hosted.lock_owner_payment_session(p_origin,p_tag);
    IF a.verifier IS NULL THEN RETURN NULL; END IF;
    IF p_owner THEN
        DELETE FROM relay_hosted.admin_sessions s WHERE s.user_id=a.user_id AND s.id=p_id AND s.verifier<>p_tag;
    ELSE
        DELETE FROM relay_hosted.customer_sessions s
            WHERE s.user_id=relay_hosted.owner_profile_person(a.user_id,p_realm,p_binding,p_local)
                AND s.provider_id=p_realm AND s.id=p_id AND s.verifier IS DISTINCT FROM p_current_customer;
    END IF;
    RETURN FOUND;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.end_profile_session(text,bytea,uuid,bytea,bytea,bytea,uuid,boolean) FROM PUBLIC;
