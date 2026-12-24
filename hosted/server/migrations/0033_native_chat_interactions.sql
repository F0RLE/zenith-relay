ALTER TABLE relay_hosted.text_inventory DROP CONSTRAINT text_inventory_wire_api_check,
    ADD CONSTRAINT text_inventory_wire_api_check
        CHECK (wire_api IN ('responses','chat_completions','messages','gemini','gemini_interactions'));

CREATE FUNCTION relay_hosted.text_endpoint_wire(endpoint text) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE substring(endpoint from '/v1(?:beta)?(?:/[^?]*)?$')
        WHEN '/v1' THEN 'responses'
        WHEN '/v1/chat/completions' THEN 'chat_completions'
        WHEN '/v1/messages' THEN 'messages'
        WHEN '/v1beta' THEN 'gemini'
        WHEN '/v1/interactions' THEN 'gemini_interactions'
        WHEN '/v1beta/interactions' THEN 'gemini_interactions'
    END WHERE octet_length(endpoint)<=256
        AND endpoint ~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/v1(?:beta)?(?:/[^?]*)?$'
$$;

CREATE FUNCTION relay_hosted.generation_addresses(saved text) RETURNS SETOF text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT saved
    UNION ALL
    SELECT saved||suffix FROM unnest(ARRAY['/chat/completions','/messages','/interactions']) suffix
        WHERE right(saved,3)='/v1'
    UNION ALL
    SELECT left(saved,-3)||'/v1beta' WHERE right(saved,3)='/v1'
    UNION ALL
    SELECT saved||'/interactions' WHERE right(saved,7)='/v1beta'
$$;

CREATE OR REPLACE FUNCTION relay_hosted.generation_address_matches(saved text, checked text) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.generation_addresses(saved) endpoint WHERE endpoint=checked)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.source_generation_view(iid uuid, target uuid) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH saved AS MATERIALIZED (
        SELECT w.configuration_revision,w.group_overrides,w.models,w.endpoint,
            s.qualification_scope_ref AS scope,coalesce(v.inventory_epoch,0) AS epoch
        FROM relay_hosted.connection_secret_slots k
        JOIN relay_hosted.service_control s ON s.installation_id=k.installation_id
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,target)
        LEFT JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(iid,target)
            AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
        WHERE (k.installation_id,k.connection_id,k.purpose)=(iid,target,'provider')
            AND k.generation IS NOT NULL AND v.action IS DISTINCT FROM 'trash'
    ), checked AS MATERIALIZED (
        SELECT i.model,x.wire_api FROM saved s
        JOIN relay_hosted.current_text_inventory i ON (i.installation_id,i.source_id,i.scope_id)=(iid,target,s.scope)
        JOIN relay_hosted.text_inventory x ON x.id=i.id
        WHERE relay_hosted.source_copy_route(iid,target,i.base_url,i.uses_proxy)
            AND NOT relay_hosted.text_inventory_revoked(i.id)
    ), configurable AS (
        SELECT relay_hosted.text_endpoint_wire(addr) AS wire FROM saved s
        CROSS JOIN LATERAL relay_hosted.generation_addresses(s.endpoint) addr
    ), ids AS MATERIALIZED (
        SELECT m.model COLLATE "C" FROM saved s
        CROSS JOIN LATERAL relay_hosted.member_source_model_ids(iid,target,s.scope,s.epoch,statement_timestamp()) m(model)
    ), models AS (
        SELECT model FROM ids
        UNION
        SELECT m.model COLLATE "C" FROM saved s CROSS JOIN LATERAL unnest(s.models) m(model)
        WHERE NOT EXISTS (SELECT FROM ids)
    ), options AS (
        SELECT m.model,p.publisher,ARRAY(
            SELECT unnest(verified.wires)
            UNION
            SELECT c.wire FROM configurable c WHERE c.wire IS NOT NULL
                AND (c.wire IN ('responses','chat_completions') OR m.model COLLATE "C" ~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$')
            ORDER BY 1
        ) AS wires,verified.wires AS verified_wires
        FROM models m LEFT JOIN relay_hosted.reference_publishers p
            ON (p.installation_id,p.model)=(iid,lower(m.model COLLATE "C"))
        CROSS JOIN LATERAL (SELECT ARRAY(
            SELECT DISTINCT c.wire_api FROM checked c WHERE c.model=m.model ORDER BY c.wire_api
        ) AS wires) verified
    )
    SELECT jsonb_build_object('source_id',target,'revision',s.configuration_revision::text,
        'group_overrides',coalesce(s.group_overrides,'{}'::jsonb),
        'items',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'model',o.model,'group',o.publisher,'wires',o.wires,'verified_wires',o.verified_wires)
            ORDER BY array_position(l.publisher_order,coalesce(o.publisher,'')) NULLS LAST,
                array_position(l.model_order,o.model) NULLS LAST,o.publisher NULLS LAST,o.model)
            FROM options o LEFT JOIN relay_hosted.model_display_layout l ON l.installation_id=iid),'[]'::jsonb))
    FROM saved s
$$;

CREATE OR REPLACE FUNCTION relay_hosted.save_source_generation(origin text, tag bytea, target uuid, expected bigint, choices jsonb)
    RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; current_view jsonb; stamp timestamptz;
BEGIN
    IF jsonb_typeof(choices)<>'object' OR octet_length(choices::text)>16384 OR expected<0 THEN RETURN 'invalid'; END IF;
    IF EXISTS(SELECT FROM jsonb_each_text(choices) c
            WHERE c.key COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$' OR c.value IS NULL
                OR c.value NOT IN ('responses','chat_completions','messages','gemini','gemini_interactions'))
        THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    current_view:=relay_hosted.source_generation_view(iid,target);
    IF current_view->>'revision' IS NULL THEN RETURN 'missing'; END IF;
    IF current_view->'group_overrides'=choices THEN RETURN 'saved'; END IF;
    IF (current_view->>'revision')::bigint<>expected OR expected>=9223372036854775807 THEN RETURN 'conflict'; END IF;
    IF EXISTS(SELECT FROM jsonb_each_text(choices) c
        WHERE current_view->'group_overrides'->>c.key IS DISTINCT FROM c.value AND NOT EXISTS (
            SELECT FROM jsonb_array_elements(current_view->'items') m
            WHERE coalesce(m->>'group','other')=c.key AND m->'wires' ? c.value
        )) THEN RETURN 'conflict'; END IF;
    UPDATE relay_hosted.web_source_intakes w
        SET group_overrides=choices,configuration_revision=expected+1
        WHERE (w.installation_id,w.source_id)=(iid,target) AND w.committed_at IS NOT NULL
            AND w.edit_target IS NULL AND w.configuration_revision=expected;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    RETURN 'saved';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.approve_web_source(origin text, tag bytea, op uuid, name text, url text,
    declared text[], proxied boolean, verifier bytea, mac bytea) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; prior relay_hosted.web_source_intakes;
    stamp timestamptz; model_pattern text; wire text;
BEGIN
    wire:=relay_hosted.text_endpoint_wire(url);
    model_pattern:=CASE WHEN wire IN ('responses','chat_completions') THEN '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        ELSE '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$' END;
    IF origin NOT LIKE 'https://%' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR name IS NULL OR name<>btrim(name) OR char_length(name) NOT BETWEEN 1 AND 80 OR name ~ '[[:cntrl:]]'
        OR wire IS NULL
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
            WHEN (prior.session_tag,prior.verifier_digest,prior.payload_mac) IS DISTINCT FROM (tag,verifier,mac) THEN 'conflict'
            WHEN prior.expires_at<=stamp THEN 'expired'
            ELSE 'approved' END;
    END IF;
    IF EXISTS(SELECT FROM relay_hosted.static_source_provisions p WHERE (p.installation_id,p.operation_id)=(iid,op))
        THEN RETURN 'conflict'; END IF;
    DELETE FROM relay_hosted.web_source_intakes w
        WHERE w.installation_id=iid AND w.committed_at IS NULL AND w.expires_at<=stamp;
    IF (SELECT count(*) FROM relay_hosted.web_source_intakes w
        WHERE w.installation_id=iid AND w.committed_at IS NULL)>=24 THEN RETURN 'limit'; END IF;
    INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,actor,label,endpoint,models,proxied,
        session_tag,verifier_digest,payload_mac,expires_at)
        VALUES(iid,op,sess.user_id,name,url,declared,proxied,tag,verifier,mac,stamp+interval '2 minutes');
    RETURN 'approved';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.record_text_check(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, endpoint text, model_id text, label text, input_limit integer,
    output_limit integer, multiplier integer, overhead integer, closure integer, lifetime integer, pin inet) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid; expiry timestamptz; stamp timestamptz; prev relay_hosted.text_inventory; expected bytea; profile jsonb;
    epoch bigint; wire text;
BEGIN
    wire:=relay_hosted.text_endpoint_wire(endpoint);
    IF wire IS NULL OR (wire NOT IN ('responses','chat_completions') AND
        model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$') THEN RETURN false; END IF;
    IF pin IS NULL THEN
        IF endpoint NOT LIKE 'http://%' THEN RETURN false; END IF;
    ELSIF family(pin)<>4 OR masklen(pin)<>32 OR proxied OR endpoint NOT LIKE 'https://%' THEN RETURN false;
    END IF;
    profile:=jsonb_build_object('id',item,'scope',scope,'source',source,'source_label',label,'endpoint',endpoint,
        'model',model_id,'provider_revision',provider_rev,'proxy_revision',proxy_rev,'uses_proxy',proxied,
        'max_input_bytes',input_limit,'max_output_tokens',output_limit,'tokens_per_byte',multiplier,'overhead_tokens',overhead,
        'close_after_s',closure,'valid_for_s',lifetime);
    IF pin IS NOT NULL THEN profile:=profile||jsonb_build_object('direct_ipv4',host(pin)); END IF;
    expected:=sha256(convert_to(profile::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,expiry FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v WHERE (v.installation_id,v.source_id)=(iid,source);
    epoch:=coalesce(epoch,0);
    stamp:=clock_timestamp();
    IF iid IS NULL OR expiry<=stamp OR lifetime NOT BETWEEN 60 AND 86400 OR NOT EXISTS(
        SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.scope_id=scope AND j.source_id=source
            AND j.digest=expected AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=epoch)
        OR NOT relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied) THEN RETURN false; END IF;
    SELECT * INTO prev FROM relay_hosted.text_inventory WHERE id=item;
    IF FOUND THEN RETURN (prev.scope_id,prev.source_id,prev.provider_revision,prev.proxy_revision,prev.uses_proxy,prev.base_url,
        prev.model,prev.source_label,prev.max_input_bytes,prev.max_output_tokens,prev.tokens_per_byte,prev.overhead_tokens,
        prev.close_after_s,prev.inventory_epoch,prev.wire_api)
        =(scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,closure,epoch,wire)
        AND prev.direct_ipv4 IS NOT DISTINCT FROM pin AND prev.valid_until>stamp; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_inventory i WHERE i.scope_id=scope
        AND (isfinite(expiry) OR i.valid_until>stamp))>=128 THEN RETURN false; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,checked_at,valid_until,
        direct_ipv4,inventory_epoch,wire_api)
        VALUES(item,scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,
            closure,stamp,least(expiry,stamp+lifetime*interval '1 second'),pin,epoch,wire);
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item,scope,model_id);
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.read_usage_report(
    origin text, provider uuid, binding bytea, token bytea, report uuid, f relay_hosted.usage_filter,
    before_id uuid, target uuid, view_kind text
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid; result jsonb;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF view_kind IS NULL OR view_kind NOT IN ('overview','page','export')
        OR (view_kind<>'page' AND (report IS NULL OR before_id IS NOT NULL OR target IS NOT NULL))
        OR (view_kind='overview' AND coalesce(f.bucket::text,f.key_id::text,f.execution,
            f.accounting,f.protocol,f.transport,f.search,f.today::text) IS NOT NULL)
        OR (before_id IS NOT NULL AND target IS NOT NULL)
        OR (f.model IS NOT NULL AND (f.model COLLATE "C") !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
        OR f.execution NOT IN ('reserved','dispatched','completed','incomplete','failed','uncertain')
        OR f.accounting NOT IN ('held','pending','settled','released')
        OR f.protocol NOT IN ('responses','chat_completions','messages','gemini','gemini_interactions','images')
        OR f.transport NOT IN ('http','websocket')
        OR (f.search IS NOT NULL AND (char_length(f.search) NOT BETWEEN 1 AND 64 OR f.search COLLATE "C" ~ '[[:cntrl:]]'))
        OR f.today IS FALSE
    THEN RETURN '{"error":"invalid_filter"}'; END IF;
    IF report IS NULL THEN
        IF target IS NULL OR before_id IS NOT NULL OR NOT (f IS NULL) THEN RETURN '{"error":"invalid_filter"}'; END IF;
        SELECT jsonb_build_object('items',jsonb_build_array(relay_hosted.usage_receipt(r)),
            'diagnostic',relay_hosted.customer_request_diagnostic(r)) INTO result
        FROM relay_hosted.text_requests r WHERE r.workspace_id=space AND r.id=target;
        RETURN coalesce(result,'{"items":[],"diagnostic":null}');
    END IF;
    SELECT relay_hosted.usage_report_payload(h,f,before_id,target,view_kind) INTO result
    FROM relay_hosted.usage_reports h WHERE h.id=report AND h.workspace_id=space AND h.expires_at>clock_timestamp();
    RETURN coalesce(result,'{"error":"report_not_found"}');
END $$;

REVOKE ALL ON FUNCTION relay_hosted.text_endpoint_wire(text), relay_hosted.generation_addresses(text) FROM PUBLIC;
