-- Bind optional native features to the existing single-send check. The
-- base digest still verifies the full route (including proxy pins) in both
-- record_text_check overloads. The new field is compared independently on
-- every step and cannot be added to an already prepared or completed item.
ALTER TABLE relay_hosted.text_check_attempts
    ADD COLUMN message_features text[] NOT NULL DEFAULT '{}',
    ADD CONSTRAINT message_features_valid CHECK (
        message_features <@ ARRAY['function_tools','tool_choice','reasoning']::text[]
        AND (NOT 'tool_choice'=ANY(message_features) OR 'function_tools'=ANY(message_features)));

DO $migration$
DECLARE
    target regprocedure;
    original text;
    marker text;
    replacement text;
BEGIN
    target:='relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text)'::regprocedure;
    original:=pg_get_functiondef(target);
    FOR marker,replacement IN SELECT * FROM (VALUES
        ('DECLARE iid uuid;', 'DECLARE features text[] := ARRAY[]::text[]; iid uuid;'),
        ($m$profile_digest:=sha256(convert_to(profile::text,'UTF8'));$m$,
         $m$IF profile ? 'message_features' THEN
            IF profile->>'endpoint' IS DISTINCT FROM 'https://api.anthropic.com/v1/messages'
                OR jsonb_typeof(profile->'message_features')<>'array' THEN RETURN 'denied'; END IF;
            features:=ARRAY(SELECT jsonb_array_elements_text(profile->'message_features'));
            IF cardinality(features) NOT BETWEEN 1 AND 3 OR array_position(features,NULL) IS NOT NULL
                OR cardinality(features)<>(SELECT count(DISTINCT f) FROM unnest(features) f)
                OR NOT features <@ ARRAY['function_tools','tool_choice','reasoning']::text[]
                OR ('tool_choice'=ANY(features) AND NOT 'function_tools'=ANY(features))
                THEN RETURN 'denied'; END IF;
        END IF;
        profile_digest:=sha256(convert_to((profile-'message_features')::text,'UTF8'));$m$),
        ('job.digest<>profile_digest', 'job.digest<>profile_digest OR job.message_features<>features'),
        ('digest,expires_at,inventory_epoch)', 'digest,expires_at,inventory_epoch,message_features)'),
        ($m$interval '2 minutes'),coalesce(v.inventory_epoch,0));$m$,
         $m$interval '2 minutes'),coalesce(v.inventory_epoch,0),features);$m$)
    ) changes(pattern,patched) LOOP
        IF array_length(string_to_array(original,marker),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected qualification step: %',marker;
        END IF;
        original:=replace(original,marker,replacement);
    END LOOP;
    EXECUTE original;
END $migration$;

-- Call only on eligible inventory. A compatible host is distinct from a
-- direct host with no optional features (NULL versus an empty array).
CREATE FUNCTION relay_hosted.native_message_features(item uuid, endpoint text) RETURNS text[]
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE WHEN endpoint='https://api.anthropic.com/v1/messages' THEN coalesce((
        SELECT j.message_features FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.claimed
    ),'{}'::text[]) END
$$;
REVOKE ALL ON FUNCTION relay_hosted.native_message_features(uuid,text) FROM PUBLIC;

-- Select one supported combination for display, never union partial suppliers.
CREATE OR REPLACE FUNCTION relay_hosted.text_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT jsonb_build_object('relay_http_features',features,
        'formats',jsonb_build_object('input',CASE WHEN 'images'=ANY(features)
            THEN ARRAY['text','image'] ELSE ARRAY['text'] END,'output',ARRAY['text']))
    FROM (SELECT coalesce(CASE WHEN relay_hosted.text_endpoint_wire((o).base_url)='messages' THEN (
        SELECT f.features FROM relay_hosted.text_offer_supply(o) b
        CROSS JOIN LATERAL (SELECT relay_hosted.native_message_features(b.id,b.base_url) AS features OFFSET 0) f
        ORDER BY cardinality(f.features) DESC NULLS LAST,b.id LIMIT 1
    ) ELSE (
        SELECT s.http_features FROM relay_hosted.text_offer_supply(o) b
        JOIN relay_hosted.local_account_supply a ON (a.item,a.source_id)=(b.id,b.source_id) AND a.configured
        JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id AND s.model=(o).model
        JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=((o).scope_id,s.capacity_key)
            AND m.routes->>(o).model=s.source_id::text
        WHERE (relay_hosted.current_text_supply_policy((o).scope_id,(o).model)).primary_kind IS DISTINCT FROM 'subscription'
        ORDER BY s.source_id LIMIT 1
    ) END,'{}'::text[]) AS features) profile
$$;

-- Carry the exact physical item's evidence to the shared worker.
DO $migration$
DECLARE
    target regprocedure:='relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)'::regprocedure;
    original text;
    marker text;
    replacement text;
BEGIN
    original:=pg_get_functiondef(target);
    marker:='|| CASE WHEN m.capacity_key IS NULL';
    IF array_length(string_to_array(original,marker),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected native supplier projection: %',target;
    END IF;
    EXECUTE replace(original,marker,$m$|| CASE WHEN i.base_url='https://api.anthropic.com/v1/messages'
            THEN jsonb_build_object('message_features',relay_hosted.native_message_features(i.id,i.base_url))
            ELSE '{}'::jsonb END
            || CASE WHEN m.capacity_key IS NULL$m$);

    -- Filter before pacing and recheck the same item under the send lock.
    -- NULL keeps ordinary counts unchanged; [] requires a direct route.
    target:='relay_hosted.key_text_count_route(text,uuid,bytea,text,text,integer,uuid,bigint)'::regprocedure;
    original:=pg_get_functiondef(target);
    FOR marker,replacement IN SELECT * FROM (VALUES
        ('chosen_revision bigint)', 'chosen_revision bigint, required_messages jsonb DEFAULT NULL)'),
        ('WHERE (l.public_origin,l.model)=(origin,model_id);',
         'WHERE (l.public_origin,l.model)=(origin,model_id) AND relay_hosted.key_allows_model(kid,l.model);'),
        ('WHERE chosen IS NULL OR (x.id,x.rate_revision)=(chosen,chosen_revision)',
         $m$WHERE (chosen IS NULL OR (x.id,x.rate_revision)=(chosen,chosen_revision))
            AND (required_messages IS NULL OR (wire='messages' AND jsonb_typeof(required_messages)='array'
                AND to_jsonb(relay_hosted.native_message_features(x.id,x.base_url)) @> required_messages))$m$),
        ('WHERE (x.id,x.rate_revision)=(chosen,chosen_revision))',
         $m$WHERE (x.id,x.rate_revision)=(chosen,chosen_revision) AND relay_hosted.key_allows_model(kid,o.model)
                AND (required_messages IS NULL OR
                    to_jsonb(relay_hosted.native_message_features(x.id,x.base_url)) @> required_messages))$m$),
        ($m$'rate_revision',p.rate_revision);$m$,
         $m$'rate_revision',p.rate_revision,'message_features',
                coalesce(relay_hosted.native_message_features(p.id,p.base_url),'{}'::text[]));$m$)
    ) changes(pattern,patched) LOOP
        IF array_length(string_to_array(original,marker),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected count contract: %',marker;
        END IF;
        original:=replace(original,marker,replacement);
    END LOOP;
    DROP FUNCTION relay_hosted.key_text_count_route(text,uuid,bytea,text,text,integer,uuid,bigint);
    EXECUTE original;
END $migration$;
REVOKE ALL ON FUNCTION relay_hosted.key_text_count_route(text,uuid,bytea,text,text,integer,uuid,bigint,jsonb) FROM PUBLIC;

-- Keep the same key, workspace, offer and model checks for both HTTP
-- protocols. Old callers supply an array and can only reach Responses.
CREATE OR REPLACE FUNCTION relay_hosted.key_http_features_allowed(origin text, kid uuid, proof bytea,
    requested text, required_features jsonb) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
    AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=CASE
            WHEN jsonb_typeof(required_features)='array' THEN 'responses'
            WHEN required_features->>'wire'='messages' THEN 'messages' END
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
            ) ELSE (relay_hosted.text_http_profile(o)->'relay_http_features') @> f.features END
    )
$$;
