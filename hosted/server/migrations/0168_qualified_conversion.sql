-- Inventory wire = customer contract. The endpoint, grant generation, pins,
-- rate and physical capacity still describe the supplier. Preexisting checks
-- stay native; a new combination requires its own single-send operation.
ALTER TABLE relay_hosted.text_check_attempts ADD COLUMN conversion jsonb,
    ADD CONSTRAINT conversion_not_native CHECK (conversion IS NULL OR cardinality(message_features)=0);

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
        OR profile->>'endpoint' IS DISTINCT FROM 'https://api.anthropic.com/v1/messages'
        OR pair NOT IN (
            '{"client_wire":"responses","features":[]}'::jsonb,
            '{"client_wire":"responses","features":["function_tools"]}'::jsonb,
            '{"client_wire":"responses","features":["function_tools","tool_choice"]}'::jsonb,
            '{"client_wire":"responses","features":["tool_choice","function_tools"]}'::jsonb)
    ) THEN RETURN 'denied'; END IF;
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

-- Both overloads delegate here. Validate the original physical wire first;
-- the operator cannot change the client wire between claim and record.
CREATE OR REPLACE FUNCTION relay_hosted.record_text_check(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, endpoint text, model_id text, label text, input_limit integer,
    output_limit integer, multiplier integer, overhead integer, closure integer, lifetime integer, pin inet, proxy_pin inet)
    RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE iid uuid; expiry timestamptz; stamp timestamptz; prev relay_hosted.text_inventory; expected bytea;
    profile jsonb; epoch bigint; wire text; pair jsonb;
BEGIN
    wire:=relay_hosted.text_endpoint_wire(endpoint);
    IF wire IS NULL OR (wire NOT IN ('responses','chat_completions')
        AND endpoint NOT IN ('https://router.huggingface.co/v1/messages','https://openrouter.ai/api/v1/messages')
        AND model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$') THEN RETURN false; END IF;
    IF pin IS NULL THEN
        IF endpoint NOT LIKE 'http://%' OR proxy_pin IS NOT NULL THEN RETURN false; END IF;
    ELSIF family(pin)<>4 OR masklen(pin)<>32 OR endpoint NOT LIKE 'https://%'
        OR proxied IS DISTINCT FROM (proxy_pin IS NOT NULL)
        OR (proxy_pin IS NOT NULL AND (proxy_rev<=0 OR family(proxy_pin)<>4 OR masklen(proxy_pin)<>32))
        THEN RETURN false;
    END IF;
    profile:=jsonb_build_object('id',item,'scope',scope,'source',source,'source_label',label,'endpoint',endpoint,
        'model',model_id,'provider_revision',provider_rev,'proxy_revision',proxy_rev,'uses_proxy',proxied,
        'max_input_bytes',input_limit,'max_output_tokens',output_limit,'tokens_per_byte',multiplier,'overhead_tokens',overhead,
        'close_after_s',closure,'valid_for_s',lifetime);
    IF pin IS NOT NULL THEN profile:=profile||jsonb_build_object('direct_ipv4',host(pin)); END IF;
    IF proxy_pin IS NOT NULL THEN profile:=profile||jsonb_build_object('proxy_ipv4',host(proxy_pin)); END IF;
    expected:=sha256(convert_to(profile::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,expiry FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v WHERE (v.installation_id,v.source_id)=(iid,source);
    epoch:=coalesce(epoch,0);
    stamp:=clock_timestamp();
    SELECT j.conversion INTO pair FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.scope_id=scope AND j.source_id=source
        AND j.digest=expected AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=epoch;
    IF NOT FOUND OR iid IS NULL OR expiry<=stamp OR lifetime NOT BETWEEN 60 AND 86400
        OR relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied) IS NOT TRUE THEN RETURN false; END IF;
    IF pair IS NOT NULL THEN
        IF wire<>'messages' OR proxied OR NOT EXISTS(
            SELECT FROM relay_hosted.source_grant_capacity g
            WHERE (g.installation_id,g.connection_id)=(iid,source) AND g.included AND g.plan_connector IS NULL
        ) THEN RETURN false; END IF;
        wire:=pair->>'client_wire';
    END IF;
    SELECT * INTO prev FROM relay_hosted.text_inventory WHERE id=item;
    IF FOUND THEN RETURN (prev.scope_id,prev.source_id,prev.provider_revision,prev.proxy_revision,prev.uses_proxy,prev.base_url,
        prev.model,prev.source_label,prev.max_input_bytes,prev.max_output_tokens,prev.tokens_per_byte,prev.overhead_tokens,
        prev.close_after_s,prev.inventory_epoch,prev.wire_api)
        =(scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,closure,epoch,wire)
        AND prev.direct_ipv4 IS NOT DISTINCT FROM pin AND prev.proxy_ipv4 IS NOT DISTINCT FROM proxy_pin
        AND prev.valid_until>stamp; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,checked_at,valid_until,
        direct_ipv4,inventory_epoch,wire_api,proxy_ipv4)
        VALUES(item,scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,
            overhead,closure,stamp,least(expiry,stamp+lifetime*interval '1 second'),pin,epoch,wire,proxy_pin);
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item,scope,model_id);
    PERFORM relay_hosted.check_text_route_capacity(scope);
    RETURN true;
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN false;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_stream_check(origin text, scope uuid, op uuid, inventory uuid, step text) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE i relay_hosted.text_inventory; profile jsonb; result text; prior uuid;
BEGIN
    IF step NOT IN ('prepare','claim','record') OR op=inventory
        OR op='00000000-0000-0000-0000-000000000000' THEN RETURN NULL; END IF;
    PERFORM FROM relay_hosted.service_control s JOIN relay_hosted.installations h ON h.id=s.installation_id
        WHERE h.public_origin=origin AND s.qualification_scope_ref=scope AND s.mode='qualification' FOR UPDATE OF s;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT original.* INTO i FROM relay_hosted.current_text_inventory c
        JOIN relay_hosted.text_inventory original ON original.id=c.id
        JOIN relay_hosted.configuration_revisions q ON q.id=c.scope_id
        WHERE c.id=inventory AND c.scope_id=scope AND c.public_origin=origin AND q.expires_at>clock_timestamp()
            AND NOT relay_hosted.text_inventory_fenced(c.id);
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT operation_id INTO prior FROM relay_hosted.text_stream_checks WHERE inventory_id=i.id;
    IF FOUND THEN RETURN CASE WHEN prior=op THEN jsonb_build_object('state','done') END; END IF;
    profile:=jsonb_build_object('id',op,'scope',scope,'source',i.source_id,'provider_revision',i.provider_revision,
        'proxy_revision',i.proxy_revision,'uses_proxy',i.uses_proxy,'stream_inventory',i.id);
    IF step='record' THEN
        PERFORM FROM relay_hosted.text_check_attempts j WHERE j.id=op AND j.scope_id=scope AND j.source_id=i.source_id
            AND j.digest=sha256(convert_to(profile::text,'UTF8')) AND j.claimed AND j.expires_at>clock_timestamp() FOR UPDATE;
        IF NOT FOUND THEN RETURN NULL; END IF;
        INSERT INTO relay_hosted.text_stream_checks(inventory_id,operation_id) VALUES(i.id,op);
        RETURN jsonb_build_object('state','done');
    END IF;
    result:=relay_hosted.text_check_step(origin,scope,op,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy,profile,step);
    IF result='prepared' THEN
        RETURN jsonb_build_object('state','prepared','source',i.source_id,'endpoint',i.base_url,'model',i.model,
            'provider_revision',i.provider_revision,'proxy_revision',i.proxy_revision,'uses_proxy',i.uses_proxy,
            'direct_ipv4',host(i.direct_ipv4),'max_input_bytes',i.max_input_bytes,'max_output_tokens',i.max_output_tokens,
            'tokens_per_byte',i.tokens_per_byte,'overhead_tokens',i.overhead_tokens)
            || coalesce((SELECT jsonb_build_object('conversion',j.conversion) FROM relay_hosted.text_check_attempts j
                WHERE j.id=i.id AND j.claimed AND j.conversion IS NOT NULL),'{}'::jsonb);
    END IF;
    RETURN jsonb_build_object('state',result);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_quote_item(
    binding relay_hosted.text_supply_binding, input_bytes integer, cost bigint,
    busy boolean, priority integer, has_grant boolean, included boolean,
    connector text, physical uuid, policy jsonb, occupied bigint)
    RETURNS jsonb LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog'
AS $$
DECLARE quote jsonb; pair jsonb;
BEGIN
    quote:=jsonb_build_object(
        'item',(binding).id,'source',(binding).source_id,'model',(binding).model,
        'endpoint',(binding).base_url,
        'source_grant',(binding).base_url LIKE 'https://%' AND has_grant,
        'included_grant',coalesce(included,false),'plan_connector',connector,
        'provider_revision',(binding).provider_revision,'proxy_revision',(binding).proxy_revision,
        'uses_proxy',(binding).uses_proxy,'direct_ipv4',host((binding).direct_ipv4),
        'input_bytes',input_bytes,'rate_revision',(binding).rate_revision,
        'cost',cost,'busy',busy,'priority',priority);
    IF (binding).base_url='https://api.anthropic.com/v1/messages' THEN
        SELECT j.conversion INTO pair FROM relay_hosted.text_check_attempts j WHERE j.id=(binding).id AND j.claimed;
        quote:=quote || CASE WHEN pair IS NOT NULL THEN jsonb_build_object('conversion',pair)
            ELSE jsonb_build_object('message_features',relay_hosted.native_message_features((binding).id,(binding).base_url)) END;
    END IF;
    IF physical IS NOT NULL THEN
        quote:=quote || jsonb_build_object('account',
            policy||jsonb_build_object('physical',physical,'occupied',occupied));
    END IF;
    RETURN quote;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.take_source_probe(origin text) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE b relay_hosted.text_supply_binding; settings relay_hosted.source_probe_settings;
    job relay_hosted.source_probe_jobs; stamp timestamptz:=clock_timestamp(); target uuid; expired uuid; was_claimed boolean;
BEGIN
    IF NOT pg_try_advisory_xact_lock(hashtextextended('source-probe-queue',0)) THEN RETURN NULL; END IF;
    SELECT j.lease,i.source_id INTO expired,target FROM relay_hosted.source_probe_jobs j
        JOIN relay_hosted.text_inventory i ON i.id=j.item
        JOIN relay_hosted.installations h ON h.id=j.installation_id
        WHERE h.public_origin=origin AND j.lease IS NOT NULL AND j.due_at<=stamp
        ORDER BY j.due_at,j.item LIMIT 1;
    IF FOUND THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
        SELECT * INTO job FROM relay_hosted.source_probe_jobs j WHERE j.lease=expired FOR UPDATE;
        IF FOUND THEN
            UPDATE relay_hosted.source_probe_attempts a SET finished_at=stamp
                WHERE a.id=expired AND a.finished_at IS NULL;
            was_claimed:=FOUND;
            UPDATE relay_hosted.source_probe_jobs j SET lease=NULL,
                failures=CASE WHEN was_claimed THEN least(job.failures+1,8) ELSE job.failures END,
                due_at=stamp+make_interval(secs=>relay_hosted.source_probe_retry_seconds(job.failures+1,0))
                WHERE j.item=job.item;
        END IF;
        RETURN NULL;
    END IF;
    SELECT x.* INTO b FROM relay_hosted.source_probe_targets(origin) x
        LEFT JOIN relay_hosted.source_probe_jobs j ON j.item=x.id
        JOIN relay_hosted.installations h ON h.public_origin=origin
        JOIN relay_hosted.source_probe_settings p ON (p.installation_id,p.source_id)=(h.id,x.source_id)
        WHERE j.lease IS NULL AND (j.due_at IS NULL OR j.due_at<=stamp
            OR j.failures=0 AND (j.settings_revision,j.rate_revision)<>(p.revision,x.rate_revision))
            AND NOT EXISTS(SELECT FROM relay_hosted.text_route_waits w
                WHERE (w.source_id,w.model)=(x.source_id,x.model) AND w.not_before>stamp)
        ORDER BY coalesce(j.due_at,'-infinity'),x.id LIMIT 1;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||b.source_id::text,0));
    SELECT p.* INTO settings FROM relay_hosted.source_probe_settings p JOIN relay_hosted.installations h ON h.id=p.installation_id
        WHERE h.public_origin=origin AND p.source_id=b.source_id AND p.interval_s IS NOT NULL;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT * INTO job FROM relay_hosted.source_probe_jobs j WHERE j.item=b.id FOR UPDATE;
    IF job.lease IS NOT NULL THEN RETURN NULL; END IF;
    INSERT INTO relay_hosted.source_probe_jobs AS j(item,installation_id,settings_revision,rate_revision,due_at,lease)
        VALUES(b.id,settings.installation_id,settings.revision,b.rate_revision,stamp+interval '90 seconds',gen_random_uuid())
        ON CONFLICT (item) DO UPDATE SET
            settings_revision=excluded.settings_revision,rate_revision=excluded.rate_revision,
            due_at=excluded.due_at,lease=excluded.lease
        RETURNING * INTO job;
    RETURN jsonb_build_object('lease',job.lease,'scope',b.scope_id,'model',b.model,
        'source',b.source_id,'endpoint',b.base_url,'provider_revision',b.provider_revision,
        'proxy_revision',b.proxy_revision,'uses_proxy',b.uses_proxy,'direct_ipv4',host(b.direct_ipv4),
        'max_input_bytes',b.max_input_bytes,'max_output_tokens',least(64,b.max_output_tokens),
        'tokens_per_byte',b.tokens_per_byte,'overhead_tokens',b.overhead_tokens)
        || coalesce((SELECT jsonb_build_object('conversion',j.conversion) FROM relay_hosted.text_check_attempts j
            WHERE j.id=b.id AND j.claimed AND j.conversion IS NOT NULL),'{}'::jsonb);
END $$;

-- Reuse the native account supply-set fast path. Only a live check for
-- this exact client protocol may advertise a tool; never union suppliers.
CREATE FUNCTION relay_hosted.native_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH profile AS MATERIALIZED (
        SELECT coalesce(CASE WHEN (SELECT wire_api FROM relay_hosted.text_inventory WHERE id=(o).inventory_id)='messages' THEN (
            SELECT f.features FROM relay_hosted.text_offer_supply(o) b
            CROSS JOIN LATERAL (SELECT relay_hosted.native_message_features(b.id,b.base_url) AS features OFFSET 0) f
            ORDER BY cardinality(f.features) DESC NULLS LAST,b.id LIMIT 1
        ) ELSE (
            SELECT s.http_features FROM unnest(coalesce((
                SELECT x.items FROM relay_hosted.current_text_supply_ref((o).id,false) c
                JOIN relay_hosted.text_supply_sets x ON (x.id,x.scope_id)=(c.snapshot,(o).scope_id)
                JOIN relay_hosted.text_inventory anchor ON anchor.id=(o).inventory_id
                WHERE anchor.wire_api='responses'
            ),ARRAY(SELECT b.id FROM relay_hosted.text_offer_supply(o) b))) eligible(item)
            JOIN relay_hosted.text_inventory i ON i.id=eligible.item
            JOIN relay_hosted.local_account_supply a ON (a.item,a.source_id)=(i.id,i.source_id) AND a.configured
            JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id AND s.model=(o).model
            JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=((o).scope_id,s.capacity_key)
                AND m.routes->>(o).model=s.source_id::text
            WHERE (relay_hosted.current_text_supply_policy((o).scope_id,(o).model)).primary_kind IS DISTINCT FROM 'subscription'
            ORDER BY s.source_id LIMIT 1
        ) END,'{}'::text[]) AS features
    )
    SELECT jsonb_build_object('relay_http_features',features,
        'formats',jsonb_build_object('input',CASE WHEN 'images'=ANY(features)
            THEN ARRAY['text','image'] ELSE ARRAY['text'] END,'output',ARRAY['text']))
    FROM profile
$$;

CREATE INDEX text_checked_conversions ON relay_hosted.text_check_attempts(scope_id,id) WHERE conversion IS NOT NULL;
CREATE FUNCTION relay_hosted.converted_http_features(o relay_hosted.text_offers, streaming boolean)
    RETURNS SETOF jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT j.conversion->'features' FROM relay_hosted.text_offer_supply(o) b
    JOIN relay_hosted.text_check_attempts j ON j.id=b.id AND j.claimed AND j.conversion IS NOT NULL
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=b.scope_id
    JOIN relay_hosted.source_grant_capacity g ON (g.installation_id,g.connection_id)=(c.installation_id,b.source_id)
    WHERE g.included AND g.plan_connector IS NULL
        AND (NOT streaming OR EXISTS(SELECT FROM relay_hosted.text_stream_checks sc WHERE sc.inventory_id=b.id))
    ORDER BY jsonb_array_length(j.conversion->'features') DESC,b.id
$$;
REVOKE ALL ON FUNCTION relay_hosted.native_http_profile(relay_hosted.text_offers),
    relay_hosted.converted_http_features(relay_hosted.text_offers,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.text_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH native AS MATERIALIZED (SELECT relay_hosted.native_http_profile(o) AS profile)
    SELECT CASE WHEN profile->'relay_http_features'='[]' AND EXISTS(
        SELECT FROM relay_hosted.text_check_attempts j JOIN relay_hosted.text_inventory i ON i.id=j.id
        WHERE j.scope_id=(o).scope_id AND j.conversion IS NOT NULL AND i.model=(o).model
    ) THEN profile || jsonb_build_object('relay_http_features',coalesce((
        SELECT f FROM relay_hosted.converted_http_features(o,false) f LIMIT 1),'[]'::jsonb))
    ELSE profile END FROM native
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_http_features_allowed(origin text, kid uuid, proof bytea,
    requested text, required_features jsonb) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=CASE
            WHEN jsonb_typeof(required_features)='array' THEN 'responses'
            WHEN required_features->>'wire' IN ('messages','responses') THEN required_features->>'wire' END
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
            ) ELSE ((jsonb_typeof(required_features)='array' OR required_features->'accounts'='true')
                AND (relay_hosted.native_http_profile(o)->'relay_http_features') @> f.features)
                OR (required_features->'conversion'='true' AND EXISTS(
                    SELECT FROM relay_hosted.converted_http_features(o,required_features->'stream'='true') p
                    WHERE p @> f.features))
            END
    )
$$;
