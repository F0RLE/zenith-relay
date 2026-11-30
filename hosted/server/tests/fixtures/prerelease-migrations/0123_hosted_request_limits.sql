-- The byte limit is transport-wide. Bound the conservative token estimate too,
-- so admitted input and cache-storage holds fit in signed microdollars at allowed rates.
ALTER TABLE relay_hosted.text_inventory
    DROP CONSTRAINT text_inventory_max_input_bytes_check,
    ADD CONSTRAINT text_inventory_input_size CHECK (
        max_input_bytes BETWEEN 1 AND 4194304 AND max_input_bytes::bigint*tokens_per_byte<=4194304);

ALTER TABLE relay_hosted.text_offers
    DROP CONSTRAINT text_offers_max_input_bytes_check,
    ADD CONSTRAINT text_offers_input_size CHECK (
        max_input_bytes BETWEEN 1 AND 4194304 AND max_input_bytes::bigint*tokens_per_byte<=4194304);

CREATE OR REPLACE FUNCTION relay_hosted.approve_web_model_check(origin text,tag bytea,source uuid,op uuid,expected bigint,
    inputs jsonb,snapshot text,proof_credential bytea,proof_revision bigint,proof_counter bigint,
    proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; inst relay_hosted.installations; prior relay_hosted.web_model_checks;
    stamp timestamptz; until_at timestamptz; scope uuid; outcome text; signer uuid; profile jsonb; binding text;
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
    -- The browser cannot select an endpoint, proxy, scope or credential revision.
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
    binding:=encode(sha256(convert_to(jsonb_build_array(inst.authorization_epoch,expected,profile)::text,'UTF8')),'hex');
    IF proof_credential IS NULL THEN RETURN jsonb_build_object('state','fresh_required','snapshot',binding); END IF;
    IF snapshot IS DISTINCT FROM binding THEN RETURN '{"state":"conflict"}'; END IF;
    SELECT c.outcome,c.confirmer,c.verified_at INTO outcome,signer,stamp FROM relay_hosted.confirm_owner_payment(
        sess,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms) c;
    IF outcome<>'verified' THEN RETURN jsonb_build_object('state',outcome); END IF;
    IF until_at<=stamp THEN RETURN '{"state":"conflict"}'; END IF;
    INSERT INTO relay_hosted.web_model_checks(operation_id,installation_id,authorization_epoch,scope_id,source_id,
        source_revision,actor,confirmed_by_passkey_id,profile,approved_at,expires_at)
        VALUES(op,inst.id,inst.authorization_epoch,scope,source,expected,sess.user_id,signer,profile,
            stamp,least(until_at,stamp+interval '2 minutes'));
    RETURN '{"state":"approved"}';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea,websocket_enabled boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model',
            'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens)
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
            || CASE WHEN c.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write',c.terms) END
            || CASE WHEN w.profiles IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('websocket',w.profiles) END
            || CASE WHEN g.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cached_contents',g.terms) END
        ORDER BY l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        CROSS JOIN LATERAL (SELECT CASE WHEN $4 AND i.wire_api='responses'
            THEN relay_hosted.text_websocket_catalog(o,space) END AS profiles) w
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='gemini' THEN relay_hosted.gemini_cache_catalog(o,space) END AS terms) g
        WHERE q.workspace_id=space AND l.public_origin=origin) END FROM authorized
$$;
