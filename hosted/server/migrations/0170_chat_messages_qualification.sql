-- A client wire and a feature set identify one check, even when two
-- qualifications use the same grant, endpoint and upstream model.
CREATE FUNCTION relay_hosted.valid_text_conversion(endpoint text, pair jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT endpoint='https://api.anthropic.com/v1/messages'
        AND jsonb_typeof(pair)='object'
        AND pair->>'client_wire' IN ('responses','chat_completions')
        AND pair=jsonb_build_object('client_wire',pair->>'client_wire','features',pair->'features')
        AND pair->'features' IN ('[]'::jsonb,'["function_tools"]'::jsonb,
            '["function_tools","tool_choice"]'::jsonb,'["tool_choice","function_tools"]'::jsonb)
$$;
REVOKE ALL ON FUNCTION relay_hosted.valid_text_conversion(text,jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.text_check_step(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, profile jsonb, step text) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE iid uuid; until_at timestamptz; job relay_hosted.text_check_attempts; profile_digest bytea;
    v relay_hosted.source_serving; features text[]:='{}'; pair jsonb:=profile->'conversion';
BEGIN
    IF jsonb_typeof(profile)<>'object' OR octet_length(profile::text)>8192 OR step NOT IN ('prepare','claim','release')
        OR NOT profile @> jsonb_build_object('id',item,'scope',scope,'source',source,'provider_revision',provider_rev,
            'proxy_revision',proxy_rev,'uses_proxy',proxied) THEN RETURN 'denied'; END IF;
    IF profile ? 'message_features' THEN
        IF profile->>'endpoint' IS DISTINCT FROM 'https://api.anthropic.com/v1/messages'
            OR jsonb_typeof(profile->'message_features')<>'array' THEN RETURN 'denied'; END IF;
        features:=ARRAY(SELECT jsonb_array_elements_text(profile->'message_features'));
        IF cardinality(features) NOT BETWEEN 1 AND 5 OR array_position(features,NULL) IS NOT NULL
            OR cardinality(features)<>(SELECT count(DISTINCT f) FROM unnest(features) f)
            OR NOT features <@ ARRAY['function_tools','tool_choice','reasoning','images','structured_output']::text[]
            OR ('tool_choice'=ANY(features) AND NOT 'function_tools'=ANY(features))
            THEN RETURN 'denied'; END IF;
    END IF;
    IF pair IS NOT NULL AND (proxied OR profile ? 'message_features' OR profile ? 'stream_inventory'
        OR relay_hosted.valid_text_conversion(profile->>'endpoint',pair) IS NOT TRUE)
        THEN RETURN 'denied'; END IF;
    profile_digest:=sha256(convert_to((profile-'message_features'-'conversion')::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,until_at FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    IF iid IS NULL OR until_at<=clock_timestamp() OR relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied) IS NOT TRUE
        THEN RETURN 'denied'; END IF;
    IF pair IS NOT NULL AND NOT EXISTS(
        SELECT FROM relay_hosted.source_grant_capacity g
        WHERE (g.installation_id,g.connection_id)=(iid,source) AND g.included AND g.plan_connector IS NULL
    ) THEN RETURN 'denied'; END IF;
    SELECT * INTO v FROM relay_hosted.source_serving s WHERE (s.installation_id,s.source_id)=(iid,source);
    SELECT * INTO job FROM relay_hosted.text_check_attempts WHERE id=item FOR UPDATE;
    IF FOUND THEN
        IF job.scope_id<>scope OR job.source_id<>source OR job.digest<>profile_digest OR job.message_features<>features
            OR job.conversion IS DISTINCT FROM pair THEN RETURN 'conflict'; END IF;
        IF step='release' AND job.claimed THEN
            UPDATE relay_hosted.text_check_attempts SET expires_at=least(expires_at,clock_timestamp()) WHERE id=item;
            RETURN 'released';
        END IF;
        IF job.inventory_epoch<>coalesce(v.inventory_epoch,0) THEN RETURN 'denied'; END IF;
        IF EXISTS(SELECT FROM relay_hosted.current_text_inventory WHERE id=item) THEN RETURN 'done'; END IF;
        IF v.paused OR step='release' THEN RETURN 'denied'; END IF;
        IF job.claimed OR job.expires_at<=clock_timestamp() THEN RETURN 'unconfirmed'; END IF;
        IF step='claim' THEN
            IF NOT pg_try_advisory_xact_lock(hashtextextended('text-source:'||source::text,0)) OR relay_hosted.text_probe_in_flight(source)
                OR relay_hosted.text_source_in_flight(source) THEN RETURN 'busy'; END IF;
            UPDATE relay_hosted.text_check_attempts SET claimed=true,expires_at=clock_timestamp()+interval '2 minutes' WHERE id=item;
            RETURN 'claimed';
        END IF;
        RETURN 'prepared';
    END IF;
    IF v.paused OR step<>'prepare' OR (SELECT count(*) FROM relay_hosted.text_check_attempts a
        WHERE a.scope_id=scope AND (isfinite(until_at) OR a.expires_at>clock_timestamp()-interval '24 hours'))>=128
        THEN RETURN 'denied'; END IF;
    INSERT INTO relay_hosted.text_check_attempts(id,scope_id,source_id,digest,expires_at,inventory_epoch,message_features,conversion)
        VALUES(item,scope,source,profile_digest,least(until_at,clock_timestamp()+interval '2 minutes'),coalesce(v.inventory_epoch,0),features,pair);
    RETURN 'prepared';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_http_features_allowed(origin text, kid uuid, proof bytea,
    requested text, required_features jsonb) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=CASE
            WHEN jsonb_typeof(required_features)='array' THEN 'responses'
            WHEN required_features->>'wire' IN ('messages','responses','chat_completions') THEN required_features->>'wire' END
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT coalesce(required_features->'features',required_features) AS features) f
        WHERE l.public_origin=origin AND l.model=requested COLLATE "C"
            AND q.workspace_id=relay_hosted.qualified_key_workspace(origin,kid,proof)
            AND relay_hosted.key_allows_model(kid,l.model)
            AND jsonb_typeof(f.features)='array' AND f.features<>'[]'::jsonb
            AND CASE WHEN i.wire_api='messages' THEN EXISTS (
                SELECT FROM relay_hosted.text_offer_supply(o) b
                WHERE to_jsonb(relay_hosted.native_message_features(b.id,b.base_url)) @> f.features
            ) ELSE (i.wire_api='responses' AND (jsonb_typeof(required_features)='array' OR required_features->'accounts'='true')
                AND (relay_hosted.native_http_profile(o)->'relay_http_features') @> f.features)
                OR (required_features->'conversion'='true' AND EXISTS(
                    SELECT FROM relay_hosted.converted_http_features(o,required_features->'stream'='true') p
                    WHERE p @> f.features))
            END
    )
$$;
