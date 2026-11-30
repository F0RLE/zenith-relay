-- JSON prewarm has no output budget and requires separate route evidence.
ALTER TABLE relay_hosted.text_cache_checks
    ADD COLUMN prewarm boolean NOT NULL DEFAULT false,
    ADD CHECK (NOT prewarm OR (NOT streaming AND NOT explicit_without_breakpoints)),
    DROP CONSTRAINT text_cache_checks_pkey,
    ADD PRIMARY KEY(item,revision,workspace_id,streaming,prewarm,checked_at);

ALTER TABLE relay_hosted.text_requests
    DROP CONSTRAINT text_requests_output_bound_check,
    ADD CHECK (output_bound>0 OR (output_bound=0 AND NOT streaming AND cache_policy BETWEEN 1 AND 3));

CREATE OR REPLACE FUNCTION relay_hosted.text_cache_purchase_bound(p relay_hosted.text_supply_binding,space uuid,
    streaming boolean,sized integer,output_cap integer,policy smallint,stamp timestamptz)
RETURNS bigint LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN $5=0 AND ($3 OR $6 NOT BETWEEN 1 AND 3) THEN NULL
    WHEN $6=0 THEN
        relay_hosted.text_cost_bound($4,$5,(p).input_rate,(p).cached_rate,(p).output_rate)
    ELSE (SELECT relay_hosted.text_cost_bound($4,$5,greatest((p).input_rate,
        CASE WHEN $6&1<>0 THEN c.short_rate END,CASE WHEN $6&2<>0 THEN c.long_rate END),
        (p).cached_rate,(p).output_rate)
        FROM relay_hosted.text_cache_purchase_rates c
        JOIN LATERAL (
            SELECT e.valid_until,e.lifetimes,e.explicit_without_breakpoints FROM relay_hosted.text_cache_checks e
            WHERE (e.item,e.revision,e.workspace_id,e.streaming,e.prewarm)=(c.item,c.revision,$2,$3,$5=0)
                AND e.checked_at<=$7 ORDER BY e.checked_at DESC LIMIT 1
        ) e ON e.valid_until>$7 AND (CASE WHEN $6=4 THEN e.explicit_without_breakpoints
            ELSE (e.lifetimes&$6)=$6 END)
        WHERE (c.item,c.revision)=((p).id,(p).rate_revision)
            AND relay_hosted.text_cache_rates_cover($6,c.short_rate,c.long_rate))
    END
$$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text,oid uuid,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,parent_request uuid,policy smallint)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply uuid[]; installation uuid; parent_item uuid; cache_rate numeric; wire text;
BEGIN
    SELECT * INTO o FROM relay_hosted.text_offers WHERE id=oid;
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT w.available_micro_usd INTO STRICT balance FROM relay_hosted.wallets w WHERE w.workspace_id=space FOR NO KEY UPDATE;
    IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    IF op IS NOT NULL THEN
        SELECT * INTO r FROM relay_hosted.text_requests x WHERE (x.workspace_id,x.key_id,x.operation_tag)=(space,kid,op);
        IF FOUND THEN
            IF r.input_tag IS DISTINCT FROM body_tag OR r.streaming IS DISTINCT FROM wants_stream THEN result:='conflict';
            ELSE rid:=r.id; result:=CASE WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END; END IF;
            space:=NULL; RETURN NEXT; RETURN;
        END IF;
    END IF;
    IF o.id IS NULL OR requested_model IS DISTINCT FROM o.model OR input_bytes IS NULL OR output_cap IS NULL
        OR wants_stream IS NULL OR input_bytes NOT BETWEEN 1 AND o.max_input_bytes OR output_cap NOT BETWEEN 0 AND o.max_output_tokens THEN
        result:=CASE WHEN parent_request IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN;
    END IF;
    IF relay_hosted.lock_text_authority(origin,oid,kid,proof) IS DISTINCT FROM space
        OR NOT EXISTS(SELECT FROM relay_hosted.text_model_rules t WHERE t.id=o.inventory_id AND t.last_offer=oid) THEN
        result:=CASE WHEN parent_request IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN;
    END IF;
    SELECT s.admission_epoch,s.installation_id INTO epoch,installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id;
    SELECT i.wire_api INTO wire FROM relay_hosted.text_inventory i WHERE i.id=o.inventory_id;
    IF policy IS NULL OR policy NOT BETWEEN 0 AND 4 OR (policy=4 AND wire<>'responses')
        OR (policy<>0 AND wire NOT IN ('responses','messages'))
        OR (output_cap=0 AND (wants_stream OR parent_request IS NOT NULL OR policy NOT BETWEEN 1 AND 3)) THEN
        result:='cache_unavailable'; RETURN NEXT; RETURN;
    END IF;
    IF parent_request IS NOT NULL THEN
        SELECT p.item INTO parent_item FROM relay_hosted.text_requests x
        JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=x.attempt_id
        WHERE (x.id,x.workspace_id,x.key_id,x.authority_epoch)=(parent_request,space,kid,epoch)
            AND x.execution='completed' AND x.streaming;
        IF parent_item IS NULL OR NOT wants_stream THEN result:='continuation'; RETURN NEXT; RETURN; END IF;
    END IF;
    IF policy=0 AND wire='responses' AND EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c
        WHERE c.offer_id=oid AND c.default_responses_write) THEN policy:=1; END IF;
    IF policy<>0 THEN
        SELECT greatest(o.input_rate,CASE WHEN policy&1<>0 THEN c.short_rate END,
            CASE WHEN policy&2<>0 THEN c.long_rate END) INTO cache_rate
        FROM relay_hosted.text_cache_sale_rates c WHERE c.offer_id=oid
            AND relay_hosted.text_cache_rates_cover(policy,c.short_rate,c.long_rate);
        IF NOT FOUND THEN result:='cache_unavailable'; RETURN NEXT; RETURN; END IF;
        IF (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription' THEN
            result:='cache_unavailable'; RETURN NEXT; RETURN;
        END IF;
    END IF;
    stamp:=clock_timestamp();
    sized:=input_bytes*o.tokens_per_byte+o.overhead_tokens;
    SELECT array_agg(p.id ORDER BY p.id) INTO supply FROM relay_hosted.text_offer_supply(o) p
        WHERE (parent_item IS NULL OR p.id=parent_item)
            AND (NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=p.id))
            AND (policy=0 OR relay_hosted.text_cache_purchase_bound(p,space,wants_stream,sized,output_cap,policy,stamp) IS NOT NULL);
    IF supply IS NULL THEN result:=CASE WHEN parent_request IS NOT NULL THEN 'continuation'
        WHEN policy<>0 THEN 'cache_unavailable' ELSE 'unoffered' END; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.closed_at IS NULL)>=20 THEN
        result:='capacity'; RETURN NEXT; RETURN; END IF;
    stamp:=clock_timestamp();
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN;
    END IF;
    held:=relay_hosted.text_cost_bound(sized,output_cap,coalesce(cache_rate,o.input_rate),o.cached_rate,o.output_rate);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming,cache_policy)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply,wants_stream,policy) RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_cache_catalog(o relay_hosted.text_offers,space uuid,wire text)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    WITH sale AS MATERIALIZED (
        SELECT c.*,CASE $3 WHEN 'responses' THEN '30m' ELSE '5m' END AS short_ttl,
            CASE $3 WHEN 'responses' THEN '12h' ELSE '1h' END AS long_ttl
        FROM relay_hosted.text_cache_sale_rates c
        WHERE c.offer_id=($1).id AND $3 IN ('responses','messages')
    ), supply AS MATERIALIZED (
        SELECT s AS binding,s.id
        FROM sale CROSS JOIN LATERAL relay_hosted.text_offer_supply($1) s
        WHERE (relay_hosted.current_text_supply_policy(($1).scope_id,($1).model)).primary_kind IS DISTINCT FROM 'subscription'
    ), supported AS (
        SELECT transport.streaming,transport.prewarm,mode.policy,mode.ttls
        FROM sale c CROSS JOIN (VALUES(false,false),(true,false),(false,true)) transport(streaming,prewarm)
        CROSS JOIN LATERAL (VALUES
            (1::smallint,jsonb_build_array(c.short_ttl)),(2::smallint,jsonb_build_array(c.long_ttl)),
            (3::smallint,jsonb_build_array(c.short_ttl,c.long_ttl)),(4::smallint,'[]'::jsonb)
        ) mode(policy,ttls)
        WHERE (mode.policy<>4 OR $3='responses')
            AND relay_hosted.text_cache_rates_cover(mode.policy,c.short_rate,c.long_rate)
            AND EXISTS(SELECT FROM supply s
                WHERE (NOT transport.streaming OR EXISTS(SELECT FROM relay_hosted.text_stream_checks x WHERE x.inventory_id=s.id))
                    AND relay_hosted.text_cache_purchase_bound(s.binding,$2,transport.streaming,0,
                        CASE WHEN transport.prewarm THEN 0 ELSE 1 END,mode.policy,statement_timestamp()) IS NOT NULL)
    )
    SELECT jsonb_strip_nulls(jsonb_build_object(
        'usd_per_million',jsonb_build_object(c.short_ttl,c.short_rate::text,c.long_ttl,c.long_rate::text),
        'tariff_revision',($1).revision::text,
        'default_ttl',CASE WHEN $3='responses' AND c.default_responses_write THEN c.short_ttl END,
        'json',coalesce((SELECT jsonb_agg(s.ttls ORDER BY s.policy) FROM supported s WHERE NOT s.streaming AND NOT s.prewarm),'[]'::jsonb),
        'sse',coalesce((SELECT jsonb_agg(s.ttls ORDER BY s.policy) FROM supported s WHERE s.streaming),'[]'::jsonb),
        'prewarm_json',(SELECT jsonb_agg(s.ttls ORDER BY s.policy) FROM supported s WHERE s.prewarm)))
    FROM sale c
$$;
