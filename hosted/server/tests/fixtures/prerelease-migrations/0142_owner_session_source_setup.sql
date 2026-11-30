ALTER TABLE relay_hosted.web_source_intakes ALTER COLUMN confirmed_by_passkey_id DROP NOT NULL;

DROP FUNCTION relay_hosted.approve_web_source(text,bytea,uuid,text,text,text[],boolean,bytea,bytea,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.approve_web_source(origin text,tag bytea,op uuid,name text,url text,declared text[],proxied boolean,
    verifier bytea,mac bytea)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; prior relay_hosted.web_source_intakes;
    stamp timestamptz; model_pattern text;
BEGIN
    model_pattern:=CASE WHEN url LIKE '%/v1' THEN '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        ELSE '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$' END;
    IF origin NOT LIKE 'https://%' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR name IS NULL OR name<>btrim(name) OR char_length(name) NOT BETWEEN 1 AND 80 OR name ~ '[[:cntrl:]]'
        OR url IS NULL OR octet_length(url)>256
        OR url !~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/(v1(/messages)?|v1beta)$'
        OR declared IS NULL OR cardinality(declared)>128 OR coalesce(array_ndims(declared),1)<>1
        OR EXISTS(SELECT FROM unnest(declared) m WHERE m IS NULL OR m COLLATE "C" !~ model_pattern)
        OR (SELECT count(DISTINCT lower(m COLLATE "C")) FROM unnest(declared) m)<>cardinality(declared)
        OR proxied IS NULL OR octet_length(verifier) IS DISTINCT FROM 32 OR octet_length(mac) IS DISTINCT FROM 32
        THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.web_source_intakes AS w WHERE (w.installation_id,w.operation_id)=(iid,op);
    IF FOUND THEN
        RETURN CASE WHEN (prior.actor,prior.label,prior.endpoint,prior.models,prior.proxied)
                IS DISTINCT FROM (sess.user_id,name,url,declared,proxied) THEN 'conflict'
            WHEN prior.committed_at IS NOT NULL THEN 'conflict'
            WHEN (prior.session_tag,prior.verifier_digest,prior.payload_mac) IS DISTINCT FROM (tag,verifier,mac)
                THEN 'conflict'
            WHEN prior.expires_at<=stamp THEN 'expired'
            ELSE 'approved' END;
    END IF;
    IF EXISTS(SELECT FROM relay_hosted.static_source_provisions p WHERE (p.installation_id,p.operation_id)=(iid,op))
        THEN RETURN 'conflict'; END IF;
    DELETE FROM relay_hosted.web_source_intakes w
        WHERE w.installation_id=iid AND w.committed_at IS NULL AND w.expires_at<=stamp;
    IF (SELECT count(*) FROM relay_hosted.web_source_intakes w
        WHERE w.installation_id=iid AND w.committed_at IS NULL)>=24 THEN RETURN 'limit'; END IF;
    INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,actor,
        label,endpoint,models,proxied,session_tag,verifier_digest,payload_mac,expires_at)
        VALUES(iid,op,sess.user_id,name,url,declared,proxied,tag,verifier,mac,stamp+interval '2 minutes');
    RETURN 'approved';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.web_source_access(origin text,iid uuid,op uuid,verifier bytea)
RETURNS TABLE(source_id uuid,proxied boolean,payload_mac bytea)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE permit relay_hosted.web_source_intakes; sess relay_hosted.admin_sessions; stamp timestamptz;
BEGIN
    SELECT * INTO permit FROM relay_hosted.web_source_intakes w WHERE (w.installation_id,w.operation_id)=(iid,op)
        AND w.verifier_digest=verifier AND w.committed_at IS NULL AND w.expires_at>clock_timestamp();
    IF NOT FOUND THEN RETURN; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,permit.session_tag);
    IF sess.user_id IS DISTINCT FROM permit.actor THEN RETURN; END IF;
    -- Hold the owner and intake fences through storage and acknowledgement.
    PERFORM pg_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN; END IF;
    IF permit.confirmed_by_passkey_id IS NOT NULL THEN
        PERFORM FROM relay_hosted.admin_credentials k WHERE k.passkey_id=permit.confirmed_by_passkey_id
            AND k.user_id=permit.actor AND k.revoked_at IS NULL FOR SHARE;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    RETURN QUERY SELECT w.source_id,w.proxied,w.payload_mac FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.operation_id,w.source_id,w.session_tag,w.verifier_digest)
            =(iid,op,permit.source_id,sess.verifier,verifier)
        AND w.committed_at IS NULL AND w.expires_at>clock_timestamp();
END $$;

ALTER TABLE relay_hosted.web_model_checks
    ALTER COLUMN confirmed_by_passkey_id DROP NOT NULL,
    ADD COLUMN session_tag bytea CHECK (octet_length(session_tag)=32),
    ADD CHECK (num_nonnulls(confirmed_by_passkey_id,session_tag)=1);

DROP FUNCTION relay_hosted.approve_web_model_check(text,bytea,uuid,uuid,bigint,jsonb,text,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.approve_web_model_check(origin text,tag bytea,source uuid,op uuid,expected bigint,inputs jsonb)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; inst relay_hosted.installations; prior relay_hosted.web_model_checks;
    stamp timestamptz; until_at timestamptz; scope uuid; profile jsonb;
BEGIN
    IF origin NOT LIKE 'https://%' OR source IS NULL OR op IS NULL OR source='00000000-0000-0000-0000-000000000000'
        OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL OR expected<0
        OR jsonb_typeof(inputs) IS DISTINCT FROM 'object' OR octet_length(inputs::text)>512
        OR NOT EXISTS(SELECT FROM jsonb_to_record(inputs)
            AS i(model text,max_input_bytes integer,max_output_tokens integer,tokens_per_byte integer,overhead_tokens integer)
            WHERE i.model ~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$' AND i.max_input_bytes BETWEEN 14 AND 4194304
            AND i.max_output_tokens BETWEEN 1 AND 1000000 AND i.tokens_per_byte BETWEEN 1 AND 16
            AND i.overhead_tokens BETWEEN 0 AND 65536 AND i.max_input_bytes::bigint*i.tokens_per_byte<=4194304)
        THEN RETURN '{"state":"invalid"}'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN '{"state":"denied"}'; END IF;
    SELECT * INTO STRICT inst FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('web-model-checks:'||inst.id::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN '{"state":"denied"}'; END IF;
    SELECT * INTO prior FROM relay_hosted.web_model_checks w WHERE w.operation_id=op;
    IF FOUND THEN
        RETURN CASE WHEN (prior.installation_id,prior.actor,prior.source_id,prior.source_revision)
            =(inst.id,sess.user_id,source,expected) AND prior.profile @> inputs
            THEN '{"state":"approved"}'::jsonb ELSE '{"state":"conflict"}'::jsonb END;
    END IF;
    SELECT q.id,q.expires_at INTO scope,until_at FROM relay_hosted.service_control s
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE s.installation_id=inst.id AND s.mode='qualification';
    IF scope IS NULL OR until_at<=stamp THEN RETURN '{"state":"conflict"}'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    -- Bind the test to the server-selected endpoint, scope and both secret revisions.
    SELECT inputs||jsonb_build_object('id',op,'scope',scope,'source',source,'source_label',w.label,'endpoint',w.endpoint,
        'provider_revision',k.revision,'proxy_revision',coalesce(p.revision,0),'uses_proxy',p.generation IS NOT NULL,
        'close_after_s',65,'valid_for_s',3600) INTO profile
    FROM relay_hosted.web_source_intakes w
    JOIN relay_hosted.connection_secret_slots k
        ON (k.installation_id,k.connection_id,k.purpose)=(w.installation_id,w.source_id,'provider') AND k.generation IS NOT NULL
    LEFT JOIN relay_hosted.connection_secret_slots p
        ON (p.installation_id,p.connection_id,p.purpose)=(w.installation_id,w.source_id,'proxy')
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(w.installation_id,w.source_id)
    WHERE (w.installation_id,w.source_id)=(inst.id,source) AND w.committed_at IS NOT NULL
        AND w.proxied=(p.generation IS NOT NULL) AND coalesce(v.revision,0)=expected AND NOT coalesce(v.paused,false);
    IF profile IS NULL THEN RETURN '{"state":"conflict"}'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.current_text_inventory i
        WHERE (i.scope_id,i.source_id,i.model)=(scope,source,inputs->>'model'))
        THEN RETURN '{"state":"already_verified"}'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.web_model_checks w WHERE (w.installation_id,w.scope_id,w.source_id)=(inst.id,scope,source)
        AND w.finished_at IS NULL AND coalesce(w.started_at+interval '2 minutes',w.expires_at)>clock_timestamp())
        THEN RETURN '{"state":"busy"}'; END IF;
    IF (SELECT count(*) FROM relay_hosted.web_model_checks w WHERE w.scope_id=scope)>=128
        OR (SELECT count(*) FROM relay_hosted.web_model_checks w WHERE w.scope_id=scope AND w.started_at IS NULL
            AND w.expires_at>clock_timestamp())>=16 THEN RETURN '{"state":"limit"}'; END IF;
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN '{"state":"denied"}'; END IF;
    IF until_at<=stamp THEN RETURN '{"state":"conflict"}'; END IF;
    INSERT INTO relay_hosted.web_model_checks(operation_id,installation_id,authorization_epoch,scope_id,source_id,
        source_revision,actor,session_tag,profile,approved_at,expires_at)
        VALUES(op,inst.id,inst.authorization_epoch,scope,source,expected,sess.user_id,tag,profile,
            stamp,least(until_at,stamp+interval '2 minutes'));
    RETURN '{"state":"approved"}';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.step_web_model_check(origin text,bound_profile jsonb,step text)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w relay_hosted.web_model_checks;
BEGIN
    SELECT q.* INTO w FROM relay_hosted.web_model_checks q
        JOIN relay_hosted.installations h ON h.id=q.installation_id AND h.authorization_epoch=q.authorization_epoch
        JOIN relay_hosted.service_control s ON (s.installation_id,s.qualification_scope_ref)=(h.id,q.scope_id)
        WHERE h.public_origin=origin AND s.mode='qualification' AND s.restore_operation IS NULL
            AND q.operation_id=(bound_profile->>'id')::uuid AND q.profile=bound_profile-'direct_ipv4'
            AND q.started_at IS NOT NULL AND q.finished_at IS NULL AND h.owner_user_id=q.actor
        FOR UPDATE OF s;
    IF NOT FOUND OR w.started_at+interval '2 minutes'<=clock_timestamp()
        OR (step<>'release' AND (
            EXISTS(SELECT FROM relay_hosted.current_text_inventory i
                WHERE (i.scope_id,i.source_id,i.model)=(w.scope_id,w.source_id,bound_profile->>'model'))
            OR w.source_revision<>coalesce((SELECT v.revision FROM relay_hosted.source_serving v
                WHERE (v.installation_id,v.source_id)=(w.installation_id,w.source_id)),0))) THEN RETURN 'denied'; END IF;
    IF step<>'release' THEN
        IF w.session_tag IS NOT NULL THEN
            PERFORM FROM relay_hosted.admin_sessions sess WHERE sess.verifier=w.session_tag AND sess.user_id=w.actor
                AND (relay_hosted.owner_passkey_session(origin,w.session_tag)).user_id=w.actor FOR SHARE;
        ELSE
            PERFORM FROM relay_hosted.admin_credentials c WHERE c.passkey_id=w.confirmed_by_passkey_id
                AND c.user_id=w.actor AND c.revoked_at IS NULL FOR SHARE;
        END IF;
        IF NOT FOUND THEN RETURN 'denied'; END IF;
    END IF;
    RETURN relay_hosted.text_check_step(origin,w.scope_id,w.operation_id,w.source_id,(bound_profile->>'provider_revision')::bigint,
        (bound_profile->>'proxy_revision')::bigint,(bound_profile->>'uses_proxy')::boolean,bound_profile,step);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.approve_web_source(text,bytea,uuid,text,text,text[],boolean,bytea,bytea),
    relay_hosted.approve_web_model_check(text,bytea,uuid,uuid,bigint,jsonb) FROM PUBLIC;
