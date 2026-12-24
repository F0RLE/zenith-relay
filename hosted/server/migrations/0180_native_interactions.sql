-- Native Interactions storage and stateless tool replay require separate
-- direct, included Ultra probes. Neither is implied by a converted wire.
ALTER TABLE relay_hosted.text_check_attempts ADD COLUMN interaction jsonb,
    ADD CONSTRAINT native_interaction_profile CHECK (interaction IS NULL OR (
        conversion IS NULL AND cardinality(message_features)=0 AND interaction IN (
            '{"store":true,"features":[]}'::jsonb,
            '{"store":true,"features":["function_tools"]}'::jsonb,
            '{"store":true,"features":["function_tools","tool_choice"]}'::jsonb,
            '{"store":true,"features":["tool_choice","function_tools"]}'::jsonb,
            '{"store":false,"features":["function_tools"]}'::jsonb,
            '{"store":false,"features":["function_tools","tool_choice"]}'::jsonb,
            '{"store":false,"features":["tool_choice","function_tools"]}'::jsonb)));
CREATE INDEX text_checked_interactions ON relay_hosted.text_check_attempts(scope_id,id)
    WHERE interaction IS NOT NULL;

-- Keep the existing claim, digest, grant and epoch fences. The evidence
-- belongs to the immutable inventory item, not to the source or model.
DO $migration$
DECLARE
    target regprocedure;
    definition text;
    edit record;
BEGIN
    target:='relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text)'::regprocedure;
    definition:=pg_get_functiondef(target);
    FOR edit IN SELECT * FROM (VALUES
        ($m$profile_digest:=sha256(convert_to((profile-'message_features'-'conversion')$m$,
         $m$IF profile ? 'interaction' AND (proxied OR pair IS NOT NULL OR profile ? 'message_features'
                OR profile ? 'stream_inventory' OR jsonb_typeof(profile->'interaction')<>'object'
                OR profile->>'endpoint' IS DISTINCT FROM 'https://generativelanguage.googleapis.com/v1beta/interactions')
            THEN RETURN 'denied'; END IF;
        profile_digest:=sha256(convert_to((profile-'message_features'-'conversion'-'interaction')$m$),
        ($m$IF pair IS NOT NULL AND NOT EXISTS($m$,
         $m$IF (pair IS NOT NULL OR profile ? 'interaction') AND NOT EXISTS($m$),
        ($m$OR job.conversion IS DISTINCT FROM pair$m$,
         $m$OR job.conversion IS DISTINCT FROM pair OR job.interaction IS DISTINCT FROM profile->'interaction'$m$),
        ($m$inventory_epoch,message_features,conversion)$m$,
         $m$inventory_epoch,message_features,conversion,interaction)$m$),
        ($m$coalesce(v.inventory_epoch,0),features,pair);$m$,
         $m$coalesce(v.inventory_epoch,0),features,pair,profile->'interaction');$m$)
    ) AS updates(pattern,replacement) LOOP
        IF array_length(string_to_array(definition,edit.pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected Interactions qualification contract: %',edit.pattern;
        END IF;
        definition:=replace(definition,edit.pattern,edit.replacement);
    END LOOP;
    EXECUTE definition;

    target:='relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet,inet)'::regprocedure;
    definition:=pg_get_functiondef(target);
    IF array_length(string_to_array(definition,'IF pair IS NOT NULL THEN'),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected Interactions record contract';
    END IF;
    EXECUTE replace(definition,'IF pair IS NOT NULL THEN',
        $m$IF EXISTS(SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.interaction IS NOT NULL)
            AND (endpoint<>'https://generativelanguage.googleapis.com/v1beta/interactions' OR proxied OR NOT EXISTS(
                SELECT FROM relay_hosted.source_grant_capacity g
                WHERE (g.installation_id,g.connection_id)=(iid,source) AND g.included AND g.plan_connector IS NULL))
            THEN RETURN false; END IF;
        IF pair IS NOT NULL THEN$m$);

    target:='relay_hosted.text_stream_check(text,uuid,uuid,uuid,text)'::regprocedure;
    definition:=pg_get_functiondef(target);
    IF array_length(string_to_array(definition,'WHERE j.id=i.id AND j.claimed AND j.conversion IS NOT NULL'),1)
            IS DISTINCT FROM 2 THEN RAISE EXCEPTION 'unexpected stream profile'; END IF;
    EXECUTE replace(definition,$m$|| coalesce((SELECT jsonb_build_object('conversion',j.conversion)$m$,
        $m$|| coalesce((SELECT jsonb_build_object('interaction',j.interaction) FROM relay_hosted.text_check_attempts j
                WHERE j.id=i.id AND j.claimed AND j.interaction IS NOT NULL),'{}'::jsonb)
            || coalesce((SELECT jsonb_build_object('conversion',j.conversion)$m$);

    target:='relay_hosted.text_quote_item(relay_hosted.text_supply_binding,integer,bigint,boolean,integer,boolean,boolean,text,uuid,jsonb,bigint)'::regprocedure;
    definition:=pg_get_functiondef(target);
    IF array_length(string_to_array(definition,'ELSIF (binding).base_url='),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected Interactions quote profile';
    END IF;
    EXECUTE replace(definition,'ELSIF (binding).base_url=',
        $m$ELSIF (binding).base_url='https://generativelanguage.googleapis.com/v1beta/interactions' THEN
            quote:=quote || coalesce((SELECT jsonb_build_object('interaction',j.interaction)
                FROM relay_hosted.text_check_attempts j WHERE j.id=(binding).id AND j.claimed
                    AND j.interaction IS NOT NULL),'{}'::jsonb);
        ELSIF (binding).base_url=$m$);
END $migration$;

CREATE FUNCTION relay_hosted.interaction_profiles(o relay_hosted.text_offers)
    RETURNS SETOF jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT DISTINCT j.interaction || jsonb_build_object('stream',sc.inventory_id IS NOT NULL)
    FROM relay_hosted.text_offer_supply(o) b
    JOIN relay_hosted.text_check_attempts j ON j.id=b.id AND j.claimed AND j.interaction IS NOT NULL
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=b.scope_id
    JOIN relay_hosted.source_grant_capacity g ON (g.installation_id,g.connection_id)=(c.installation_id,b.source_id)
    LEFT JOIN relay_hosted.text_stream_checks sc ON sc.inventory_id=b.id
    WHERE g.included AND g.plan_connector IS NULL AND NOT b.uses_proxy
        AND b.base_url='https://generativelanguage.googleapis.com/v1beta/interactions'
$$;
REVOKE ALL ON FUNCTION relay_hosted.interaction_profiles(relay_hosted.text_offers) FROM PUBLIC;

-- Do not advertise a stored-only capability as a store:false feature.
CREATE OR REPLACE FUNCTION relay_hosted.text_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH native AS MATERIALIZED (SELECT relay_hosted.native_http_profile(o) AS profile),
    extensions AS MATERIALIZED (
        SELECT CASE WHEN EXISTS(
            SELECT FROM relay_hosted.text_check_attempts j JOIN relay_hosted.text_inventory i ON i.id=j.id
            WHERE j.scope_id=(o).scope_id AND j.interaction IS NOT NULL AND i.model=(o).model
            AND (SELECT wire_api FROM relay_hosted.text_inventory WHERE id=(o).inventory_id)='gemini_interactions'
        ) THEN (SELECT jsonb_agg(p ORDER BY p) FROM relay_hosted.interaction_profiles(o) p) END AS modes
    )
    SELECT profile || CASE WHEN modes IS NULL THEN '{}'::jsonb
        ELSE jsonb_build_object('relay_interaction_profiles',modes) END
        || CASE WHEN profile->'relay_http_features'='[]' AND (modes IS NOT NULL OR EXISTS(
            SELECT FROM relay_hosted.text_check_attempts j JOIN relay_hosted.text_inventory i ON i.id=j.id
            WHERE j.scope_id=(o).scope_id AND j.conversion IS NOT NULL AND i.model=(o).model
        )) THEN jsonb_build_object('relay_http_features',coalesce((
            SELECT features FROM (
                SELECT f AS features FROM relay_hosted.converted_http_features(o,false) f
                UNION ALL SELECT p->'features' FROM jsonb_array_elements(modes) p WHERE p->'store'='false'
            ) qualified ORDER BY jsonb_array_length(features) DESC,features LIMIT 1),'[]'::jsonb))
        ELSE '{}'::jsonb END
    FROM native,extensions
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_http_features_allowed(origin text, kid uuid, proof bytea,
    requested text, required_features jsonb) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=CASE
            WHEN jsonb_typeof(required_features)='array' THEN 'responses'
            WHEN required_features->>'wire' IN ('messages','responses','chat_completions','gemini','gemini_interactions')
                THEN required_features->>'wire' END
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT coalesce(required_features->'features',required_features) AS features) f
        WHERE l.public_origin=origin AND l.model=requested COLLATE "C"
            AND q.workspace_id=relay_hosted.qualified_key_workspace(origin,kid,proof)
            AND relay_hosted.key_allows_model(kid,l.model)
            AND jsonb_typeof(f.features)='array'
            AND (f.features<>'[]'::jsonb OR (i.wire_api='gemini_interactions' AND required_features->'store'='true'))
            AND (CASE
                WHEN i.wire_api='gemini_interactions' THEN EXISTS(
                    SELECT FROM relay_hosted.interaction_profiles(o) p
                    WHERE p->'store'=required_features->'store' AND (p->'features') @> f.features
                        AND (required_features->'stream'='false' OR p->'stream'='true'))
                WHEN i.wire_api='messages' THEN EXISTS (
                    SELECT FROM relay_hosted.text_offer_supply(o) b
                    WHERE to_jsonb(relay_hosted.native_message_features(b.id,b.base_url)) @> f.features)
                WHEN i.wire_api='responses' AND (jsonb_typeof(required_features)='array' OR required_features->'accounts'='true')
                    THEN (relay_hosted.native_http_profile(o)->'relay_http_features') @> f.features
                ELSE false END
            OR CASE WHEN required_features->'conversion'='true' AND required_features->'store' IS DISTINCT FROM 'true'::jsonb
                THEN EXISTS (SELECT FROM relay_hosted.converted_http_features(o,required_features->'stream'='true') p
                    WHERE p @> f.features)
                ELSE false END)
    )
$$;

-- A terminal publishes only a keyed commitment. A matching ID alone is
-- insufficient: the caller, dialog, model, checkpoint and ordered call
-- group are in the commitment; the purchase identifies the exact grant.
CREATE OR REPLACE FUNCTION relay_hosted.capture_gemini_continuation_terminal(oid uuid, rid uuid, aid uuid,
    kind text, inputs bigint, cached bigint, outputs bigint, elapsed integer, cache jsonb,
    resume_tag bytea, hit_limit boolean) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE stamp timestamptz;
BEGIN
    IF kind IS NULL OR kind NOT IN ('completed','incomplete') OR octet_length(resume_tag) IS DISTINCT FROM 32
        OR hit_limit IS NULL OR (kind='completed' AND hit_limit) THEN RETURN false; END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,elapsed,NULL,NULL,cache) THEN
        RETURN false;
    END IF;
    stamp:=clock_timestamp();
    INSERT INTO relay_hosted.gemini_continuation_bindings AS prior(key_id,token_tag,parent_id,exhausted,expires_at)
    SELECT r.key_id,resume_tag,r.id,hit_limit,e.observed_at+interval '5 minutes'
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
    JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
    JOIN relay_hosted.text_inventory i ON i.id=p.item
    WHERE r.id=rid AND e.observed_at<r.close_by AND e.observed_at+interval '5 minutes'>stamp
        AND ((i.wire_api='gemini' AND e.outcome='incomplete') OR
            (i.wire_api='gemini_interactions' AND NOT hit_limit AND EXISTS(
                SELECT FROM relay_hosted.text_check_attempts j
                WHERE j.id=i.id AND j.claimed AND j.interaction->'store'='true')))
    ON CONFLICT (key_id,token_tag) DO UPDATE SET
        parent_id=CASE WHEN prior.expires_at<=stamp THEN EXCLUDED.parent_id ELSE prior.parent_id END,
        exhausted=CASE WHEN prior.expires_at<=stamp THEN EXCLUDED.exhausted ELSE prior.exhausted END,
        expires_at=greatest(prior.expires_at,EXCLUDED.expires_at),
        ambiguous=prior.expires_at>stamp
    WHERE prior.expires_at<=stamp OR (prior.parent_id,prior.exhausted) IS DISTINCT FROM (EXCLUDED.parent_id,EXCLUDED.exhausted);
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_gemini_continuation(origin text, kid uuid, proof bytea, op bytea,
    body_tag bytea, claim_tag bytea, model_id text, input_len integer, output_cap integer,
    wants_stream boolean, resume_tag bytea, target uuid)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint,upstream_name text)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE w uuid; o relay_hosted.text_offers; parent uuid; parent_item uuid; prior_cap integer;
    exhausted boolean; sized bigint; protocol text; prior_context bigint;
BEGIN
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    PERFORM FROM relay_hosted.wallets a WHERE a.workspace_id=w FOR NO KEY UPDATE;
    SELECT prior.result,prior.rid INTO result,rid
    FROM relay_hosted.key_text_repeat(origin,kid,proof,op,body_tag,wants_stream) prior;
    IF FOUND THEN RETURN NEXT; RETURN; END IF;
    SELECT i.wire_api INTO protocol FROM relay_hosted.gemini_continuation_bindings b
    JOIN relay_hosted.text_requests r ON r.id=b.parent_id
    JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
    JOIN relay_hosted.text_inventory i ON i.id=p.item
    WHERE (b.key_id,b.token_tag)=(kid,resume_tag) AND NOT b.ambiguous AND b.expires_at>clock_timestamp();
    IF protocol='gemini_interactions' AND target IS NULL THEN
        SELECT listed.* INTO o FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_offers listed ON listed.id=l.id
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=protocol
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=w
        WHERE l.public_origin=origin AND l.model=model_id;
    ELSIF protocol='gemini' THEN
        o:=relay_hosted.gemini_cache_offer(origin,w,model_id);
    ELSE
        result:='gemini_continuation'; RETURN NEXT; RETURN;
    END IF;
    PERFORM FROM relay_hosted.text_model_rules m
        WHERE m.id=o.inventory_id AND m.last_offer=o.id AND m.enabled FOR SHARE;
    IF NOT FOUND THEN result:='gemini_continuation'; RETURN NEXT; RETURN; END IF;
    SELECT r.id,p.item,r.output_bound,b.exhausted,e.input_tokens+e.output_tokens
        INTO parent,parent_item,prior_cap,exhausted,prior_context
    FROM relay_hosted.gemini_continuation_bindings b
    JOIN relay_hosted.text_requests r ON r.id=b.parent_id
    JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
    JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
    JOIN relay_hosted.text_offer_supply(o) route ON route.id=p.item
    WHERE (b.key_id,b.token_tag)=(kid,resume_tag) AND NOT b.ambiguous AND b.expires_at>clock_timestamp()
        AND (r.workspace_id,r.key_id)=(w,kid)
        AND (CASE WHEN protocol='gemini' THEN e.outcome='incomplete'
            ELSE r.accounting='settled' AND e.outcome IN ('completed','incomplete')
                AND e.input_tokens IS NOT NULL AND e.output_tokens IS NOT NULL END)
        AND e.observed_at<r.close_by AND coalesce(e.output_tokens,0)<=r.output_bound
        AND coalesce(e.input_tokens,0)<=r.input_bound
        AND (NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks sc WHERE sc.inventory_id=p.item));
    IF NOT FOUND OR output_cap IS NULL OR output_cap>o.max_output_tokens
        OR (protocol='gemini' AND CASE WHEN exhausted THEN output_cap<=prior_cap ELSE output_cap<>prior_cap END) THEN
        result:='gemini_continuation'; RETURN NEXT; RETURN;
    END IF;
    -- Gemini re-supplies the original input. An Interactions delta does
    -- not: cover the last verified context as well as the new bytes.
    sized:=input_len::bigint+((CASE WHEN protocol='gemini' THEN prior_cap ELSE prior_context END)
        +o.tokens_per_byte-1)/o.tokens_per_byte;
    IF input_len NOT BETWEEN 1 AND o.max_input_bytes OR sized>o.max_input_bytes THEN
        result:='gemini_continuation'; RETURN NEXT; RETURN;
    END IF;
    BEGIN
        IF target IS NULL THEN
            SELECT x.* INTO result,rid,attempt,space,epoch,held,offer,tariff
            FROM relay_hosted.reserve_published_text(origin,kid,proof,op,body_tag,claim_tag,model_id,sized::integer,
                output_cap,wants_stream,protocol,NULL,0::smallint,NULL) x;
        ELSE
            SELECT x.* INTO result,rid,attempt,space,epoch,held,offer,tariff,upstream_name
            FROM relay_hosted.reserve_cached_gemini(origin,kid,proof,op,body_tag,claim_tag,model_id,sized::integer,
                output_cap,wants_stream,target) x;
        END IF;
        IF result='new' THEN
            INSERT INTO relay_hosted.gemini_continuation_inputs(request_id,item,parent_id)
                SELECT r.id,parent_item,parent FROM relay_hosted.text_requests r
                WHERE r.id=rid AND parent_item=ANY(relay_hosted.text_supply_items(r));
            IF NOT FOUND THEN RAISE SQLSTATE 'P0131'; END IF;
        END IF;
    EXCEPTION WHEN SQLSTATE 'P0131' THEN
        result:='gemini_continuation'; rid:=NULL;
    END;
    RETURN NEXT;
END $$;
