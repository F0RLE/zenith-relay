DROP FUNCTION relay_hosted.owner_passkey_context(text,bytea);
DROP FUNCTION relay_hosted.change_owner_passkey(text,bytea,uuid,bytea,bigint,bigint,boolean,boolean,bigint,uuid,bytea,jsonb,text);

CREATE FUNCTION relay_hosted.owner_passkey_context(p_origin text,p_tag bytea)
RETURNS TABLE(owner_id uuid,deadline_ms bigint,sign_in_key uuid,active_ids uuid[],credentials bytea[])
LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT s.user_id,floor(extract(epoch FROM statement_timestamp())*1000)::bigint+180000,
        CASE WHEN s.created_at>statement_timestamp()-interval '5 minutes' THEN k.passkey_id END,
        keys.ids,keys.credentials
    FROM relay_hosted.owner_passkey_session(p_origin,p_tag) s
    LEFT JOIN relay_hosted.admin_credentials k ON k.user_id=s.user_id AND k.credential_id=s.credential_id AND k.revoked_at IS NULL
    CROSS JOIN LATERAL (
        SELECT array_agg(c.passkey_id) ids,array_agg(c.credential_id) credentials
        FROM relay_hosted.admin_credentials c WHERE c.user_id=s.user_id AND c.revoked_at IS NULL
    ) keys
    WHERE s.verifier IS NOT NULL
$$;

CREATE FUNCTION relay_hosted.change_owner_passkey(p_origin text,p_tag bytea,p_owner uuid,p_deadline_ms bigint,
    p_revoke uuid,p_new_credential bytea,p_new_passkey jsonb,p_label text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; stamp timestamptz; stamp_ms bigint;
    target uuid; target_credential bytea; confirmer uuid; active_count bigint;
BEGIN
    IF p_owner IS NULL OR relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner
        THEN RETURN 'denied'; END IF;
    SELECT t.* INTO sess FROM relay_hosted.admin_sessions t WHERE t.verifier=p_tag AND t.user_id=p_owner
        AND (relay_hosted.owner_passkey_session(p_origin,p_tag)).user_id=p_owner FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    stamp_ms:=floor(extract(epoch FROM stamp)*1000)::bigint;
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF p_deadline_ms IS NULL OR p_deadline_ms<=stamp_ms OR p_deadline_ms>stamp_ms+180000 THEN RETURN 'expired'; END IF;
    SELECT k.passkey_id INTO confirmer FROM relay_hosted.admin_credentials k
        WHERE k.user_id=p_owner AND k.credential_id=sess.credential_id AND k.revoked_at IS NULL;
    IF confirmer IS NULL OR sess.created_at<=stamp-interval '5 minutes' THEN RETURN 'sign_in_required'; END IF;
    SELECT count(*) INTO active_count FROM relay_hosted.admin_credentials WHERE user_id=p_owner AND revoked_at IS NULL;

    IF p_revoke IS NOT NULL THEN
        IF num_nonnulls(p_new_credential,p_new_passkey,p_label)<>0 THEN RETURN 'changed'; END IF;
        SELECT credential_id INTO target_credential FROM relay_hosted.admin_credentials
            WHERE user_id=p_owner AND passkey_id=p_revoke AND revoked_at IS NULL;
        IF NOT FOUND THEN RETURN 'changed'; END IF;
        IF active_count<=1 THEN RETURN 'last_passkey'; END IF;
        IF p_revoke=confirmer THEN RETURN 'different_passkey_required'; END IF;
        UPDATE relay_hosted.admin_credentials SET revoked_at=stamp,revision=revision+1 WHERE passkey_id=p_revoke;
        DELETE FROM relay_hosted.admin_sessions WHERE user_id=p_owner AND credential_id=target_credential;
        INSERT INTO relay_hosted.owner_passkey_changes(owner_id,passkey_id,confirmed_by,action,at)
            VALUES(p_owner,p_revoke,confirmer,'revoked',stamp);
    ELSE
        IF active_count>=8 THEN RETURN 'passkey_limit'; END IF;
        IF p_new_credential IS NULL OR p_new_passkey IS NULL
            OR EXISTS (SELECT FROM relay_hosted.admin_credentials WHERE credential_id=p_new_credential)
        THEN RETURN 'changed'; END IF;
        INSERT INTO relay_hosted.admin_credentials(credential_id,user_id,passkey,label,created_at)
            VALUES(p_new_credential,p_owner,p_new_passkey,p_label,stamp) RETURNING passkey_id INTO target;
        INSERT INTO relay_hosted.owner_passkey_changes(owner_id,passkey_id,confirmed_by,action,at)
            VALUES(p_owner,target,confirmer,'added',stamp);
    END IF;
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.owner_passkey_context(text,bytea),
    relay_hosted.change_owner_passkey(text,bytea,uuid,bigint,uuid,bytea,jsonb,text) FROM PUBLIC;
