-- Explicit cache is provider-owned storage, not a cache-write token bucket.
CREATE TABLE relay_hosted.gemini_cache_sale_rates (
    offer_id uuid PRIMARY KEY REFERENCES relay_hosted.text_offers,
    creation_rate numeric(30,12) NOT NULL CHECK (creation_rate>=0 AND creation_rate<1e12),
    storage_rate numeric(30,12) NOT NULL CHECK (storage_rate>=0 AND storage_rate<1e12)
);
CREATE TABLE relay_hosted.gemini_cache_purchase_rates (
    item uuid NOT NULL,
    revision bigint NOT NULL,
    creation_rate numeric(30,12) NOT NULL CHECK (creation_rate>=0 AND creation_rate<1e12),
    storage_rate numeric(30,12) NOT NULL CHECK (storage_rate>=0 AND storage_rate<1e12),
    PRIMARY KEY(item,revision),
    FOREIGN KEY(item,revision) REFERENCES relay_hosted.text_purchase_rates
);
CREATE TABLE relay_hosted.gemini_cache_checks (
    item uuid NOT NULL,
    revision bigint NOT NULL,
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces,
    checked_at timestamptz NOT NULL,
    valid_until timestamptz NOT NULL,
    sse boolean NOT NULL,
    PRIMARY KEY(item,revision,workspace_id,checked_at),
    FOREIGN KEY(item,revision) REFERENCES relay_hosted.gemini_cache_purchase_rates,
    CHECK (valid_until>checked_at AND valid_until<=checked_at+interval '24 hours')
);
CREATE TRIGGER sealed_gemini_cache_sale BEFORE UPDATE OR DELETE ON relay_hosted.gemini_cache_sale_rates
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER sealed_gemini_cache_purchase BEFORE UPDATE OR DELETE ON relay_hosted.gemini_cache_purchase_rates
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER sealed_gemini_cache_check BEFORE UPDATE OR DELETE ON relay_hosted.gemini_cache_checks
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

ALTER TABLE relay_hosted.text_requests ADD COLUMN gemini_storage boolean NOT NULL DEFAULT false,
    DROP CONSTRAINT qualified_zero_output,
    ADD CONSTRAINT qualified_zero_output CHECK (CASE WHEN gemini_storage THEN
        output_bound=0 AND NOT streaming AND cache_policy=0 AND websocket_features IS NULL
        AND num_nonnulls(input_tokens,cached_tokens,output_tokens)=0
    ELSE output_bound>0 OR (output_bound=0 AND CASE
        WHEN websocket_features IS NOT NULL THEN websocket_features&24<>0
        ELSE NOT streaming AND cache_policy BETWEEN 1 AND 3 END) END);
CREATE TRIGGER sealed_gemini_storage_flag BEFORE UPDATE OF gemini_storage ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- The common terminal writer also serves legacy overloads. Storage settles
-- only through finish_gemini_cache, not through inference terminal evidence.
CREATE OR REPLACE FUNCTION relay_hosted.capture_text_terminal(oid uuid,rid uuid,aid uuid,kind text,inputs bigint,cached bigint,outputs bigint,
    elapsed integer,generated_ms integer,generated_tokens bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz:=clock_timestamp(); cutoff timestamptz; streamed boolean;
BEGIN
    IF kind IS NULL OR kind NOT IN ('completed','incomplete','failed') OR inputs<0 OR outputs<0
        OR (cached IS NOT NULL AND (inputs IS NULL OR cached NOT BETWEEN 0 AND inputs)) THEN RETURN false; END IF;
    SELECT r.close_by,r.streaming INTO cutoff,streamed FROM relay_hosted.text_requests r WHERE (r.id,r.attempt_id,r.offer_id)=(rid,aid,oid)
        AND NOT r.gemini_storage AND r.claimed_at IS NOT NULL AND (kind<>'failed' OR r.streaming) FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO relay_hosted.text_terminal_evidence(request_id,outcome,input_tokens,cached_tokens,output_tokens,observed_at)
        VALUES(rid,kind,inputs,cached,outputs,stamp) ON CONFLICT (request_id) DO NOTHING;
    IF FOUND THEN
        IF kind='completed' AND stamp<cutoff AND elapsed BETWEEN 0 AND 90000 THEN
            IF (streamed AND generated_ms BETWEEN 1 AND least(30000,elapsed)
                AND generated_tokens BETWEEN 1 AND generated_ms AND generated_tokens<outputs) IS NOT TRUE THEN
                generated_ms:=NULL;
                generated_tokens:=NULL;
            END IF;
            INSERT INTO relay_hosted.text_completion_timings(request_id,observed_at,elapsed_ms,generation_ms,generation_tokens)
                VALUES(rid,stamp,elapsed,generated_ms,generated_tokens);
        END IF;
        RETURN true;
    END IF;
    RETURN EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid
        AND (e.outcome,e.input_tokens,e.cached_tokens,e.output_tokens) IS NOT DISTINCT FROM (kind,inputs,cached,outputs));
END $$;

CREATE TABLE relay_hosted.gemini_cached_contents (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL,
    key_id uuid NOT NULL,
    item uuid NOT NULL REFERENCES relay_hosted.text_inventory,
    upstream_name text COLLATE "C" NOT NULL CHECK (upstream_name ~ '^cachedContents/[a-zA-Z0-9_-]{1,128}$'),
    display_name text CHECK (char_length(display_name)<=128),
    tokens integer NOT NULL CHECK (tokens>0),
    created_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    paid_until timestamptz NOT NULL,
    purge_after timestamptz NOT NULL,
    last_command uuid NOT NULL REFERENCES relay_hosted.text_requests,
    FOREIGN KEY(workspace_id,key_id) REFERENCES relay_hosted.customer_keys(workspace_id,id),
    UNIQUE(item,upstream_name),
    CHECK (created_at<=updated_at AND expires_at<=paid_until AND expires_at<=purge_after)
);
CREATE INDEX gemini_cache_owner ON relay_hosted.gemini_cached_contents(workspace_id,key_id,id);
CREATE INDEX gemini_cache_cleanup ON relay_hosted.gemini_cached_contents(purge_after,id);

CREATE TABLE relay_hosted.gemini_cache_commands (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests,
    cache_id uuid NOT NULL,
    action text NOT NULL CHECK (action IN ('create','update','delete')),
    -- Absolute expiry bounds an orphan even when the worker loses its response.
    expires_at timestamptz,
    storage_from timestamptz,
    CHECK ((action='delete')=(expires_at IS NULL) AND (expires_at IS NULL)=(storage_from IS NULL))
);
CREATE INDEX gemini_cache_create_expiry ON relay_hosted.gemini_cache_commands(expires_at)
    WHERE action='create';
CREATE TRIGGER sealed_gemini_cache_command BEFORE UPDATE OR DELETE ON relay_hosted.gemini_cache_commands
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TABLE relay_hosted.gemini_cache_usage (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.gemini_cache_commands,
    tokens integer NOT NULL CHECK (tokens>0),
    storage_seconds numeric(16,6) NOT NULL CHECK (storage_seconds>=0)
);
CREATE TRIGGER sealed_gemini_cache_usage BEFORE UPDATE OR DELETE ON relay_hosted.gemini_cache_usage
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TABLE relay_hosted.gemini_cache_inputs (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests,
    cache_id uuid NOT NULL
);
CREATE TRIGGER sealed_gemini_cache_input BEFORE UPDATE OR DELETE ON relay_hosted.gemini_cache_inputs
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE FUNCTION relay_hosted.fresh_gemini_cache_check(item uuid,rev bigint,space uuid,stamp timestamptz)
RETURNS SETOF relay_hosted.gemini_cache_checks LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT c.* FROM (
        SELECT e.* FROM relay_hosted.gemini_cache_checks e
        WHERE (e.item,e.revision,e.workspace_id)=($1,$2,$3) AND e.checked_at<=$4
        ORDER BY e.checked_at DESC LIMIT 1
    ) c WHERE c.valid_until>$4
$$;

CREATE FUNCTION relay_hosted.gemini_cache_offer(origin text,space uuid,model_id text)
RETURNS relay_hosted.text_offers LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT o.* FROM relay_hosted.active_text_listings l
    JOIN relay_hosted.text_offers o ON o.id=l.id
    JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api='gemini'
    JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=$2
    WHERE l.public_origin=$1 AND l.model=$3
        AND (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind IS DISTINCT FROM 'subscription'
$$;

CREATE FUNCTION relay_hosted.gemini_cache_resource(c relay_hosted.gemini_cached_contents)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_strip_nulls(jsonb_build_object('name','cachedContents/'||c.id,
        'model','models/'||i.model,'displayName',c.display_name,
        'createTime',to_char(c.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'updateTime',to_char(c.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'expireTime',to_char(c.expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'usageMetadata',jsonb_build_object('totalTokenCount',c.tokens)))
    FROM relay_hosted.text_inventory i WHERE i.id=c.item
$$;

CREATE FUNCTION relay_hosted.active_gemini_caches(space uuid,kid uuid,stamp timestamptz)
RETURNS SETOF relay_hosted.gemini_cached_contents LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT c.* FROM relay_hosted.gemini_cached_contents c JOIN relay_hosted.text_requests r ON r.id=c.last_command
    WHERE (c.workspace_id,c.key_id)=($1,$2) AND c.expires_at>$3 AND r.execution='completed' AND r.closed_at IS NOT NULL
$$;

CREATE FUNCTION relay_hosted.key_gemini_cached_contents(origin text,kid uuid,proof bytea,target uuid,page_size integer,after_id uuid)
RETURNS jsonb LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH auth AS (SELECT relay_hosted.qualified_key_workspace($1,$2,$3) AS space),
    page AS MATERIALIZED (
        SELECT c.id,relay_hosted.gemini_cache_resource(c) AS value
        FROM auth CROSS JOIN LATERAL relay_hosted.active_gemini_caches(auth.space,$2,statement_timestamp()) c
        WHERE ($4 IS NULL OR c.id=$4) AND ($6 IS NULL OR c.id>$6)
        ORDER BY c.id LIMIT least(greatest($5,1),1000)+1
    )
    SELECT CASE WHEN auth.space IS NOT NULL THEN CASE WHEN $4 IS NOT NULL
        THEN coalesce((SELECT value FROM page),'{}'::jsonb) ELSE jsonb_build_object(
            'cachedContents',coalesce((SELECT jsonb_agg(value ORDER BY id) FROM
                (SELECT * FROM page ORDER BY id LIMIT least(greatest($5,1),1000)) selected),'[]'::jsonb))
            || coalesce((SELECT jsonb_build_object('nextPageToken',id) FROM page
                WHERE (SELECT count(*) FROM page)>least(greatest($5,1),1000)
                ORDER BY id OFFSET least(greatest($5,1),1000)-1 LIMIT 1),'{}'::jsonb)
        END END FROM auth
$$;

-- Reserve cached tokens in addition to the inline input. The side binding is
-- committed with the hold and consulted at physical dispatch.
CREATE FUNCTION relay_hosted.reserve_cached_gemini(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,
    claim_tag bytea,model_id text,input_len integer,output_cap integer,wants_stream boolean,target uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint,upstream_name text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; c relay_hosted.gemini_cached_contents; o relay_hosted.text_offers; n integer; prior relay_hosted.text_requests;
BEGIN
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    PERFORM FROM relay_hosted.wallets a WHERE a.workspace_id=w FOR NO KEY UPDATE;
    SELECT * INTO prior FROM relay_hosted.text_requests r WHERE (r.workspace_id,r.key_id,r.operation_tag)=(w,kid,op);
    IF FOUND THEN
        IF prior.input_tag IS DISTINCT FROM body_tag OR prior.streaming IS DISTINCT FROM wants_stream
            OR NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x WHERE (x.request_id,x.cache_id)=(prior.id,target)) THEN
            result:='conflict';
        ELSE rid:=prior.id; result:=CASE WHEN prior.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END; END IF;
        RETURN NEXT; RETURN;
    END IF;
    SELECT x.* INTO c FROM relay_hosted.active_gemini_caches(w,kid,clock_timestamp()+interval '5 seconds') x WHERE x.id=target;
    o:=relay_hosted.gemini_cache_offer(origin,w,model_id);
    IF c.id IS NULL OR o.id IS NULL OR input_len NOT BETWEEN 1 AND o.max_input_bytes OR NOT EXISTS(
        SELECT FROM relay_hosted.text_offer_supply(o) p
        CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check(p.id,p.rate_revision,w,clock_timestamp()) e
        WHERE p.id=c.item AND (NOT wants_stream OR e.sse AND EXISTS(
            SELECT FROM relay_hosted.text_stream_checks s WHERE s.inventory_id=p.id))
    ) THEN result:='cache_unavailable'; RETURN NEXT; RETURN; END IF;
    n:=input_len+greatest(0,length(c.upstream_name)-length('cachedContents/'||c.id))
        +(c.tokens+o.tokens_per_byte-1)/o.tokens_per_byte;
    IF n>o.max_input_bytes THEN result:='cache_unavailable'; RETURN NEXT; RETURN; END IF;
    SELECT x.* INTO result,rid,attempt,space,epoch,held,offer,tariff FROM relay_hosted.reserve_published_text(
        origin,kid,proof,op,body_tag,claim_tag,model_id,n,output_cap,wants_stream,'gemini',NULL,0::smallint,NULL) x;
    IF result='new' THEN
        INSERT INTO relay_hosted.gemini_cache_inputs(request_id,cache_id) VALUES(rid,c.id);
        upstream_name:=c.upstream_name;
    END IF;
    RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_request_purchase_bound(p relay_hosted.text_supply_binding,r relay_hosted.text_requests,stamp timestamptz)
RETURNS bigint LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x WHERE x.request_id=(r).id)
        OR EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x
            JOIN LATERAL relay_hosted.active_gemini_caches((r).workspace_id,(r).key_id,$3+interval '5 seconds') c ON c.id=x.cache_id
            CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check((p).id,(p).rate_revision,(r).workspace_id,$3) e
            WHERE x.request_id=(r).id AND c.item=(p).id AND (NOT (r).streaming OR e.sse))
    THEN relay_hosted.text_transport_purchase_bound($1,(r).workspace_id,(r).streaming,(r).input_bound,
        (r).output_bound,(r).cache_policy,(r).websocket_features,$3) END
$$;

CREATE FUNCTION relay_hosted.gemini_storage_value(tokens integer,seconds numeric,creation_rate numeric,storage_rate numeric)
RETURNS numeric LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT ceil($1*($3+greatest($2,0)*$4/3600))
$$;

CREATE FUNCTION relay_hosted.gemini_cache_repeat(space uuid,kid uuid,op bytea,body_tag bytea)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN r.input_tag<>$4 OR NOT r.gemini_storage THEN '{"result":"conflict"}'::jsonb
        ELSE jsonb_build_object('result',CASE WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END,'rid',r.id) END
    FROM relay_hosted.text_requests r WHERE (r.workspace_id,r.key_id,r.operation_tag)=($1,$2,$3)
$$;

CREATE FUNCTION relay_hosted.plan_gemini_cache(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,
    model_id text,target uuid,bytes integer,lifetime_end bigint)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; c relay_hosted.gemini_cached_contents; o relay_hosted.text_offers; plan jsonb; prior jsonb;
    stamp timestamptz:=statement_timestamp(); expires timestamptz:=to_timestamp(lifetime_end/1e6); sized integer; seconds numeric;
BEGIN
    w:=relay_hosted.qualified_key_workspace(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    prior:=relay_hosted.gemini_cache_repeat(w,kid,op,body_tag);
    IF prior IS NOT NULL THEN RETURN prior; END IF;
    IF target IS NOT NULL THEN
        SELECT x.* INTO c FROM relay_hosted.active_gemini_caches(w,kid,stamp) x WHERE x.id=target;
        IF NOT FOUND THEN RETURN '{"result":"missing"}'; END IF;
        SELECT i.model INTO model_id FROM relay_hosted.text_inventory i WHERE i.id=c.item;
    END IF;
    o:=relay_hosted.gemini_cache_offer(origin,w,model_id);
    IF o.id IS NULL OR NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates s WHERE s.offer_id=o.id)
        THEN RETURN '{"result":"unoffered"}'; END IF;
    IF (target IS NULL AND (expires IS NULL OR bytes NOT BETWEEN 1 AND o.max_input_bytes))
        OR (expires IS NOT NULL AND (expires<=stamp+interval '5 seconds' OR expires>stamp+interval '1 hour'))
        THEN RETURN '{"result":"invalid"}'; END IF;
    sized:=coalesce(c.tokens,bytes*o.tokens_per_byte+o.overhead_tokens);
    seconds:=coalesce(extract(epoch FROM expires-coalesce(c.paid_until,stamp-interval '5 seconds')),0);
    SELECT jsonb_build_object('result','route','item',p.id,'source',p.source_id,'model',p.model,'endpoint',p.base_url,
        'provider_revision',p.provider_revision,'proxy_revision',p.proxy_revision,'uses_proxy',p.uses_proxy,
        'direct_ipv4',host(p.direct_ipv4),'rate_revision',p.rate_revision,'upstream_name',c.upstream_name)
    INTO plan FROM relay_hosted.text_offer_supply(o) p
    JOIN relay_hosted.gemini_cache_purchase_rates b ON (b.item,b.revision)=(p.id,p.rate_revision)
    CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check(p.id,p.rate_revision,w,stamp) e
    CROSS JOIN LATERAL (SELECT relay_hosted.gemini_storage_value(sized,seconds,
        CASE WHEN target IS NULL THEN b.creation_rate ELSE 0 END,b.storage_rate)::bigint AS bound) v
    CROSS JOIN LATERAL (SELECT relay_hosted.text_source_state(p.source_id,p.model,v.bound,stamp) AS value) availability
    WHERE c.item IS NULL OR c.item=p.id
    ORDER BY CASE availability.value WHEN 'ready' THEN 0 WHEN 'busy' THEN 1 ELSE 2 END,v.bound,p.id
    LIMIT 1;
    RETURN coalesce(plan,'{"result":"unoffered"}');
END $$;

CREATE FUNCTION relay_hosted.claim_gemini_cache(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,send_tag bytea,
    model_id text,target uuid,bytes integer,lifetime_end bigint,expected_item uuid,purchase_rev bigint)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; c relay_hosted.gemini_cached_contents; o relay_hosted.text_offers; r relay_hosted.text_requests;
    p relay_hosted.text_supply_binding; sale relay_hosted.gemini_cache_sale_rates; cost relay_hosted.gemini_cache_purchase_rates;
    control relay_hosted.service_control; prior jsonb; src uuid; balance bigint; state text; action text;
    expires timestamptz:=to_timestamp(lifetime_end/1e6); stamp timestamptz; storage_from timestamptz;
    key_expires timestamptz; sized integer; seconds numeric; held bigint; purchase_bound bigint;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR op IS NULL THEN RETURN '{"result":"invalid"}'; END IF;
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    SELECT available_micro_usd INTO STRICT balance FROM relay_hosted.wallets WHERE workspace_id=w FOR NO KEY UPDATE;
    SELECT k.expires_at INTO key_expires FROM relay_hosted.customer_keys k WHERE (k.id,k.workspace_id)=(kid,w);
    IF key_expires<=clock_timestamp() OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    prior:=relay_hosted.gemini_cache_repeat(w,kid,op,body_tag);
    IF prior IS NOT NULL THEN RETURN prior; END IF;
    IF target IS NOT NULL THEN
        SELECT x.* INTO c FROM relay_hosted.active_gemini_caches(w,kid,clock_timestamp()) x WHERE x.id=target;
        IF NOT FOUND THEN RETURN '{"result":"missing"}'; END IF;
        SELECT i.model INTO model_id FROM relay_hosted.text_inventory i WHERE i.id=c.item;
    END IF;
    action:=CASE WHEN target IS NULL THEN 'create' WHEN expires IS NULL THEN 'delete' ELSE 'update' END;
    o:=relay_hosted.gemini_cache_offer(origin,w,model_id);
    IF o.id IS NULL OR (c.item IS NOT NULL AND c.item<>expected_item)
        OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM w
        OR NOT EXISTS(SELECT FROM relay_hosted.text_model_rules z WHERE z.id=o.inventory_id AND z.last_offer=o.id)
        THEN RETURN '{"result":"unoffered"}'; END IF;
    SELECT * INTO STRICT control FROM relay_hosted.service_control WHERE qualification_scope_ref=o.scope_id;
    SELECT s.source_id INTO src FROM relay_hosted.text_inventory s JOIN relay_hosted.text_model_rules z ON z.id=s.id
        WHERE s.id=expected_item AND z.admitted AND z.purchase_revision=purchase_rev FOR SHARE OF z;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||w::text,0));
    stamp:=clock_timestamp();
    IF key_expires<=stamp OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    IF target IS NOT NULL AND c.expires_at<=stamp THEN RETURN '{"result":"missing"}'; END IF;
    IF (target IS NULL AND (expires IS NULL OR bytes NOT BETWEEN 1 AND o.max_input_bytes))
        OR (expires IS NOT NULL AND (expires<=stamp+interval '5 seconds' OR expires>stamp+interval '1 hour'))
        THEN RETURN '{"result":"invalid"}'; END IF;
    SELECT x.* INTO p FROM relay_hosted.text_offer_supply(o) x
        WHERE x.id=expected_item AND x.rate_revision=purchase_rev AND least(x.valid_until,x.scope_expires_at)>stamp;
    SELECT * INTO sale FROM relay_hosted.gemini_cache_sale_rates WHERE offer_id=o.id;
    SELECT * INTO cost FROM relay_hosted.gemini_cache_purchase_rates b WHERE (b.item,b.revision)=(p.id,p.rate_revision);
    IF cost.item IS NULL OR sale.offer_id IS NULL
        OR NOT EXISTS(SELECT FROM relay_hosted.fresh_gemini_cache_check(p.id,p.rate_revision,w,stamp))
        OR (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
        OR relay_hosted.model_publication_due(control.installation_id,o.model,true,stamp)
        THEN RETURN '{"result":"unoffered"}'; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=w AND x.closed_at IS NULL)>=20
        OR relay_hosted.text_workspace_dispatch_full(w)
        OR (target IS NULL AND (SELECT count(*) FROM (
            SELECT a.id FROM relay_hosted.gemini_cached_contents a WHERE a.workspace_id=w AND a.purge_after>stamp
            UNION ALL
            SELECT g.cache_id FROM relay_hosted.gemini_cache_commands g JOIN relay_hosted.text_requests a ON a.id=g.request_id
            WHERE g.action='create' AND a.workspace_id=w AND g.expires_at>stamp AND a.execution<>'completed'
        ) active)>=16) THEN RETURN '{"result":"capacity"}'; END IF;
    storage_from:=CASE WHEN expires IS NOT NULL THEN coalesce(c.paid_until,stamp-interval '5 seconds') END;
    seconds:=coalesce(extract(epoch FROM expires-storage_from),0);
    sized:=coalesce(c.tokens,bytes*o.tokens_per_byte+o.overhead_tokens);
    held:=relay_hosted.gemini_storage_value(sized,seconds,CASE WHEN target IS NULL THEN sale.creation_rate ELSE 0 END,sale.storage_rate);
    purchase_bound:=relay_hosted.gemini_storage_value(sized,seconds,CASE WHEN target IS NULL THEN cost.creation_rate ELSE 0 END,cost.storage_rate);
    IF balance<held THEN RETURN '{"result":"funds"}'; END IF;
    r.workspace_id:=w; r.started_at:=stamp; r.id:=gen_random_uuid(); r.authority_epoch:=control.admission_epoch;
    state:=relay_hosted.text_source_state(src,model_id,purchase_bound,stamp);
    IF state='blocked' THEN RETURN '{"result":"unoffered"}'; END IF;
    IF state IS DISTINCT FROM 'ready' OR relay_hosted.text_dispatch_preceded(origin,r,src,control.installation_id,stamp)
        THEN RETURN '{"result":"capacity"}'; END IF;
    INSERT INTO relay_hosted.text_requests(id,workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming,gemini_storage,execution,claimed_at)
    VALUES(r.id,w,kid,o.id,r.authority_epoch,op,body_tag,send_tag,sized,0,held,stamp,stamp+interval '30 seconds',
        stamp+o.close_after_s*interval '1 second',ARRAY[p.id],false,true,'dispatched',stamp) RETURNING * INTO r;
    INSERT INTO relay_hosted.gemini_cache_commands(request_id,cache_id,action,expires_at,storage_from)
        VALUES(r.id,coalesce(target,r.id),action,expires,storage_from);
    IF target IS NOT NULL THEN
        UPDATE relay_hosted.gemini_cached_contents SET last_command=r.id,purge_after=greatest(purge_after,expires,r.close_by)
            WHERE id=target;
        IF NOT FOUND THEN RAISE EXCEPTION 'cache expired during claim'; END IF;
    END IF;
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-held,reserved_micro_usd=reserved_micro_usd+held,
        revision=revision+1 WHERE workspace_id=w;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd)
        VALUES(r.attempt_id,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound);
    RETURN jsonb_build_object('result','claimed','rid',r.id,'attempt',r.attempt_id,'offer',o.id);
END $$;

CREATE FUNCTION relay_hosted.finish_gemini_cache(rid uuid,aid uuid,send_tag bytea,name text,label text,
    actual_tokens integer,created_us bigint,updated_us bigint,expires_us bigint)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests; g relay_hosted.gemini_cache_commands; c relay_hosted.gemini_cached_contents;
    p relay_hosted.text_purchase_attempts; rates relay_hosted.gemini_cache_purchase_rates; sale relay_hosted.gemini_cache_sale_rates;
    created timestamptz:=to_timestamp(created_us/1e6); changed timestamptz:=to_timestamp(updated_us/1e6);
    expiry timestamptz:=to_timestamp(expires_us/1e6); stamp timestamptz; seconds numeric:=0; n integer; debit bigint;
    charge numeric; expense numeric; over_bound boolean; receipt jsonb:='{}'::jsonb;
BEGIN
    PERFORM FROM relay_hosted.wallets w JOIN relay_hosted.text_requests x ON x.workspace_id=w.workspace_id
        WHERE (x.id,x.attempt_id,x.send_tag)=(rid,aid,finish_gemini_cache.send_tag) AND x.gemini_storage FOR NO KEY UPDATE OF w;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT * INTO STRICT r FROM relay_hosted.text_requests WHERE id=rid FOR UPDATE;
    SELECT * INTO STRICT g FROM relay_hosted.gemini_cache_commands WHERE request_id=rid;
    stamp:=clock_timestamp();
    IF r.closed_at IS NOT NULL OR r.execution NOT IN ('dispatched','uncertain') OR stamp>=r.close_by THEN RETURN NULL; END IF;
    SELECT * INTO STRICT p FROM relay_hosted.text_purchase_attempts WHERE attempt_id=aid;
    SELECT * INTO STRICT rates FROM relay_hosted.gemini_cache_purchase_rates WHERE (item,revision)=(p.item,p.rate_revision);
    SELECT * INTO STRICT sale FROM relay_hosted.gemini_cache_sale_rates WHERE offer_id=r.offer_id;
    IF g.action='create' THEN
        IF name IS NULL OR name COLLATE "C" !~ '^cachedContents/[a-zA-Z0-9_-]{1,128}$'
            OR actual_tokens IS NULL OR actual_tokens<=0 OR created IS NULL OR created<g.storage_from
            OR created>stamp+interval '5 seconds' OR expiry IS DISTINCT FROM g.expires_at
            OR expiry<=greatest(stamp,created) OR coalesce(changed,created) NOT BETWEEN created AND stamp+interval '5 seconds'
            THEN RETURN NULL; END IF;
        n:=actual_tokens;
        seconds:=extract(epoch FROM expiry-created);
    ELSE
        SELECT x.* INTO c FROM relay_hosted.gemini_cached_contents x WHERE (x.id,x.last_command)=(g.cache_id,r.id) FOR UPDATE;
        IF NOT FOUND THEN RETURN NULL; END IF;
        n:=c.tokens;
        IF g.action='update' THEN
            IF name IS DISTINCT FROM c.upstream_name OR expiry IS DISTINCT FROM g.expires_at OR expiry<=stamp
                OR (actual_tokens IS NOT NULL AND actual_tokens<>n)
                OR (created IS NOT NULL AND created<>c.created_at)
                OR coalesce(changed,stamp) NOT BETWEEN c.updated_at AND stamp+interval '5 seconds' THEN RETURN NULL; END IF;
            seconds:=greatest(0,extract(epoch FROM expiry-g.storage_from));
        END IF;
    END IF;
    charge:=relay_hosted.gemini_storage_value(n,seconds,CASE WHEN g.action='create' THEN sale.creation_rate ELSE 0 END,sale.storage_rate);
    expense:=relay_hosted.gemini_storage_value(n,seconds,CASE WHEN g.action='create' THEN rates.creation_rate ELSE 0 END,rates.storage_rate);
    over_bound:=n>r.input_bound OR charge>r.held OR expense>p.bound_micro_usd;
    IF NOT over_bound AND g.action='create' THEN
        INSERT INTO relay_hosted.gemini_cached_contents(id,workspace_id,key_id,item,upstream_name,display_name,tokens,
            created_at,updated_at,expires_at,paid_until,purge_after,last_command)
        VALUES(g.cache_id,r.workspace_id,r.key_id,p.item,name,label,n,created,coalesce(changed,created),expiry,expiry,expiry,r.id)
        ON CONFLICT (item,upstream_name) DO NOTHING RETURNING * INTO c;
        IF NOT FOUND THEN over_bound:=true; END IF;
    ELSIF NOT over_bound AND g.action='update' THEN
        UPDATE relay_hosted.gemini_cached_contents SET updated_at=coalesce(changed,stamp),expires_at=expiry,
            paid_until=greatest(paid_until,expiry),purge_after=expiry WHERE id=c.id RETURNING * INTO c;
    ELSIF NOT over_bound AND g.action='delete' THEN
        DELETE FROM relay_hosted.gemini_cached_contents WHERE id=c.id;
    END IF;
    IF over_bound THEN
        PERFORM relay_hosted.fence_text_route(r.offer_id,aid);
    ELSIF g.action<>'delete' THEN
        receipt:=relay_hosted.gemini_cache_resource(c);
    END IF;
    INSERT INTO relay_hosted.gemini_cache_usage VALUES(r.id,n,seconds);
    -- Storage has its own counters. These zeroes are not inference spend/usage evidence.
    INSERT INTO relay_hosted.text_purchase_results(attempt_id,input_tokens,cached_tokens,output_tokens,valued_micro_usd)
        VALUES(aid,0,0,0,expense);
    debit:=least(r.held,charge)::bigint;
    UPDATE relay_hosted.text_requests SET execution=CASE WHEN over_bound THEN 'failed' ELSE 'completed' END,
        accounting='settled',basis='provider_final',valued=charge,charged=debit,closed_at=stamp
        WHERE id=rid RETURNING * INTO r;
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd+r.held-debit,reserved_micro_usd=reserved_micro_usd-r.held,
        revision=revision+1 WHERE workspace_id=r.workspace_id AND reserved_micro_usd>=r.held;
    IF NOT FOUND THEN RAISE EXCEPTION 'reservation projection mismatch'; END IF;
    PERFORM relay_hosted.record_request_journal(r,'request_close');
    RETURN CASE WHEN over_bound THEN '{"unavailable":true}'::jsonb ELSE receipt END;
END $$;

CREATE FUNCTION relay_hosted.purge_gemini_cached_contents()
RETURNS void LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    DELETE FROM relay_hosted.gemini_cached_contents WHERE id IN (
        SELECT id FROM relay_hosted.gemini_cached_contents WHERE purge_after<=statement_timestamp()
        ORDER BY purge_after,id LIMIT 64 FOR UPDATE SKIP LOCKED
    )
$$;

CREATE FUNCTION relay_hosted.gemini_cache_catalog(o relay_hosted.text_offers,space uuid)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('creation_usd_per_million',s.creation_rate::text,
        'storage_usd_per_million_token_hours',s.storage_rate::text,'max_ttl_seconds',3600,'sse',p.sse)
    FROM relay_hosted.gemini_cache_sale_rates s
    CROSS JOIN LATERAL (
        SELECT bool_or(e.sse AND EXISTS(SELECT FROM relay_hosted.text_stream_checks a WHERE a.inventory_id=b.id)) AS sse
        FROM relay_hosted.text_offer_supply($1) b
        CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check(b.id,b.rate_revision,$2,statement_timestamp()) e
    ) p
    WHERE s.offer_id=($1).id AND p.sse IS NOT NULL
        AND (relay_hosted.current_text_supply_policy(($1).scope_id,($1).model)).primary_kind IS DISTINCT FROM 'subscription'
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea,websocket_enabled boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model')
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

CREATE OR REPLACE FUNCTION relay_hosted.text_receipt(r relay_hosted.text_requests)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('request_id',r.id,'key_id',r.key_id,'model',o.model,'tariff_revision',o.revision::text,
        'started_at_s',floor(extract(epoch FROM r.started_at))::bigint,'execution',r.execution,'accounting',r.accounting,'basis',r.basis,
        'input_tokens',r.input_tokens::text,'cached_tokens',r.cached_tokens::text,'output_tokens',r.output_tokens::text,
        'total_tokens',(r.input_tokens::numeric+r.output_tokens)::text,
        'currency','USD','precision',6,'hold_micro_usd',r.held::text,'charge_micro_usd',r.charged::text,
        'wallet_receipt_id',(SELECT j.id FROM relay_hosted.journal_transactions j WHERE j.request_id=r.id AND j.operation_kind='request_close'),
        'credit',(SELECT jsonb_build_object('wallet_receipt_id',j.id,'amount_micro_usd',c.amount_micro_usd::text)
            FROM relay_hosted.text_customer_credits c JOIN relay_hosted.journal_transactions j USING(request_id)
            WHERE c.request_id=r.id AND j.operation_kind='request_credit'))
        || CASE WHEN e.snapshot IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write_usage',
            CASE WHEN r.cache_priced THEN e.snapshot||'{"state":"priced"}'::jsonb ELSE e.snapshot END) END
        || CASE WHEN g.request_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_storage',
            jsonb_build_object('action',g.action,'name','cachedContents/'||g.cache_id,
                'tokens',u.tokens::text,'storage_seconds',u.storage_seconds::text)) END
    FROM relay_hosted.text_offers o
    LEFT JOIN relay_hosted.text_cache_evidence c ON c.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_cache_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_evidence terminal ON terminal.request_id=r.id
    LEFT JOIN relay_hosted.gemini_cache_commands g ON g.request_id=r.id
    LEFT JOIN relay_hosted.gemini_cache_usage u ON u.request_id=r.id
    CROSS JOIN LATERAL (SELECT CASE WHEN r.cache_policy=0 THEN c.snapshot
        WHEN r.basis='provider_final' THEN t.snapshot
        WHEN terminal.observed_at<r.close_by THEN coalesce(t.snapshot,c.snapshot)
        ELSE coalesce(c.snapshot,t.snapshot) END snapshot) e
    WHERE o.id=r.offer_id
$$;

REVOKE ALL ON FUNCTION
    relay_hosted.fresh_gemini_cache_check(uuid,bigint,uuid,timestamptz),
    relay_hosted.gemini_cache_offer(text,uuid,text),
    relay_hosted.gemini_cache_resource(relay_hosted.gemini_cached_contents),
    relay_hosted.active_gemini_caches(uuid,uuid,timestamptz),
    relay_hosted.key_gemini_cached_contents(text,uuid,bytea,uuid,integer,uuid),
    relay_hosted.reserve_cached_gemini(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,uuid),
    relay_hosted.gemini_storage_value(integer,numeric,numeric,numeric),
    relay_hosted.gemini_cache_repeat(uuid,uuid,bytea,bytea),
    relay_hosted.plan_gemini_cache(text,uuid,bytea,bytea,bytea,text,uuid,integer,bigint),
    relay_hosted.claim_gemini_cache(text,uuid,bytea,bytea,bytea,bytea,text,uuid,integer,bigint,uuid,bigint),
    relay_hosted.finish_gemini_cache(uuid,uuid,bytea,text,text,integer,bigint,bigint,bigint),
    relay_hosted.purge_gemini_cached_contents(),
    relay_hosted.gemini_cache_catalog(relay_hosted.text_offers,uuid) FROM PUBLIC;
