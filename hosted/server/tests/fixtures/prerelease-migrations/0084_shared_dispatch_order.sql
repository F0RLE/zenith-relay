ALTER TABLE relay_hosted.text_requests ADD COLUMN dispatch_wait_until timestamptz;
CREATE INDEX text_live_dispatch_wait ON relay_hosted.text_requests(dispatch_wait_until)
    WHERE execution='reserved' AND dispatch_wait_until IS NOT NULL;
CREATE INDEX text_workspace_claim_order ON relay_hosted.text_requests(workspace_id,claimed_at DESC)
    WHERE claimed_at IS NOT NULL;

CREATE FUNCTION relay_hosted.text_dispatch_rank(space uuid, queued_at timestamptz)
RETURNS timestamptz LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT greatest($2,(SELECT claimed_at FROM relay_hosted.text_requests
        WHERE workspace_id=$1 AND claimed_at IS NOT NULL ORDER BY claimed_at DESC LIMIT 1))
$$;

-- A reservation with no live worker is not a turn. Compare only requests that
-- can still use this exact physical source, even if they run on another worker.
CREATE FUNCTION relay_hosted.text_dispatch_preceded(origin text, req relay_hosted.text_requests,
    src uuid, installation uuid, stamp timestamptz)
RETURNS boolean LANGUAGE sql VOLATILE STRICT SET search_path=pg_catalog AS $$
    SELECT EXISTS(
        SELECT FROM relay_hosted.text_requests w
        JOIN relay_hosted.text_offers o ON o.id=w.offer_id
        JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND rule.admitted
            AND o.revision>=rule.first_live_revision
        JOIN relay_hosted.customer_keys k ON k.id=w.key_id
        WHERE w.execution='reserved' AND w.dispatch_wait_until>stamp
            AND least(w.claim_by,k.expires_at)>stamp AND w.authority_epoch=req.authority_epoch
            AND CASE WHEN w.workspace_id=req.workspace_id THEN (w.started_at,w.id)<(req.started_at,req.id)
                ELSE (relay_hosted.text_dispatch_rank(w.workspace_id,w.started_at),w.workspace_id)
                    < (relay_hosted.text_dispatch_rank(req.workspace_id,req.started_at),req.workspace_id) END
            AND relay_hosted.qualified_key_workspace(origin,k.id,k.verifier)=w.workspace_id
            AND NOT relay_hosted.text_workspace_dispatch_full(w.workspace_id)
            AND NOT relay_hosted.model_publication_due(installation,o.model,true,stamp)
            AND EXISTS (SELECT FROM relay_hosted.text_offer_supply(o) p
                WHERE p.source_id=src AND p.id=ANY(coalesce(w.supply_items,ARRAY[o.inventory_id]))
                    AND least(p.valid_until,p.scope_expires_at)>stamp
                    AND relay_hosted.text_source_state(src,p.model,
                        relay_hosted.text_cost_bound(w.input_bound,w.output_bound,p.input_rate,p.cached_rate,p.output_rate),stamp)='ready')
    )
$$;

REVOKE ALL ON FUNCTION relay_hosted.text_dispatch_rank(uuid,timestamptz),
    relay_hosted.text_dispatch_preceded(text,relay_hosted.text_requests,uuid,uuid,timestamptz) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.claim_text_candidate(origin text,rid uuid,aid uuid,space uuid,kid uuid,src uuid,
    model text,auth_rev bigint,tariff_rev bigint,bound bigint,tag bytea,input_cap integer,output_cap integer,
    inventory uuid,purchase_rev bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE proof bytea; o relay_hosted.text_offers; req relay_hosted.text_requests; p relay_hosted.text_supply_binding;
    stamp timestamptz; key_expires timestamptz; purchase_bound bigint; state text; installation uuid;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' THEN RETURN 'denied'; END IF;
    SELECT x.* INTO o FROM relay_hosted.text_offers x JOIN relay_hosted.text_requests r ON r.offer_id=x.id
        WHERE r.id=rid AND r.attempt_id=aid AND r.workspace_id=space AND r.key_id=kid;
    IF NOT FOUND OR (o.model,o.revision,o.max_input_bytes)<>(model,tariff_rev,input_cap) THEN RETURN 'denied'; END IF;
    SELECT k.verifier,k.expires_at INTO proof,key_expires FROM relay_hosted.customer_keys k WHERE k.id=kid AND k.workspace_id=space;
    IF proof IS NULL OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM space THEN RETURN 'denied'; END IF;
    SELECT s.installation_id INTO installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id AND s.admission_epoch=auth_rev;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM FROM relay_hosted.text_model_rules r WHERE r.id=inventory AND r.admitted AND r.purchase_revision=purchase_rev FOR SHARE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT * INTO req FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.workspace_id,r.key_id,r.offer_id,r.held,r.send_tag,r.output_bound)
            =(rid,aid,space,kid,o.id,bound,tag,output_cap) AND r.authority_epoch=auth_rev AND r.execution='reserved'
            AND inventory=ANY(coalesce(r.supply_items,ARRAY[o.inventory_id])) FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||space::text,0));
    SELECT * INTO p FROM relay_hosted.text_offer_supply(o) x
        WHERE x.id=inventory AND x.source_id=src AND x.rate_revision=purchase_rev;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    IF req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp) THEN RETURN 'denied'; END IF;
    purchase_bound:=relay_hosted.text_cost_bound(req.input_bound,req.output_bound,p.input_rate,p.cached_rate,p.output_rate);
    state:=relay_hosted.text_source_state(src,p.model,purchase_bound,stamp);
    IF state='busy' THEN RETURN 'busy'; END IF;
    IF state IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    IF relay_hosted.text_workspace_dispatch_full(space)
        OR relay_hosted.text_dispatch_preceded(origin,req,src,installation,stamp) THEN RETURN 'busy'; END IF;
    IF req.claim_by<=clock_timestamp() OR least(p.valid_until,p.scope_expires_at,key_expires)<=clock_timestamp()
        OR relay_hosted.model_publication_due(installation,o.model,true,clock_timestamp()) THEN RETURN 'denied'; END IF;
    UPDATE relay_hosted.text_requests SET execution='dispatched',claimed_at=stamp,dispatch_wait_until=NULL WHERE id=rid;
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd)
        VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound);
    RETURN 'claimed';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(origin text,rid uuid,aid uuid,kid uuid,tag bytea)
RETURNS jsonb LANGUAGE sql VOLATILE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH waiting AS MATERIALIZED (
        SELECT r.* FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND o.revision>=rule.first_live_revision
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
        JOIN relay_hosted.customer_keys k ON k.id=r.key_id
        WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=($2,$3,$4,$5) AND r.execution='reserved' AND r.claim_by>statement_timestamp()
            AND relay_hosted.qualified_key_workspace($1,k.id,k.verifier)=r.workspace_id
    ), heartbeat AS (
        UPDATE relay_hosted.text_requests r SET dispatch_wait_until=least(w.claim_by,statement_timestamp()+interval '1 second')
        FROM waiting w WHERE r.id=w.id AND r.execution='reserved'
            AND (r.dispatch_wait_until IS NULL OR r.dispatch_wait_until<=statement_timestamp()+interval '500 milliseconds')
    )
    SELECT jsonb_build_object('scope',o.scope_id,'mode',coalesce(p.mode,'automatic'),
        'workspace_busy',relay_hosted.text_workspace_dispatch_full(r.workspace_id),'items',coalesce((
        SELECT jsonb_agg(jsonb_build_object('item',i.id,'source',i.source_id,'model',i.model,'endpoint',i.base_url,
            'provider_revision',i.provider_revision,'proxy_revision',i.proxy_revision,'uses_proxy',i.uses_proxy,
            'direct_ipv4',host(i.direct_ipv4),'input_bytes',o.max_input_bytes,
            'rate_revision',i.rate_revision,'cost',v.cost,'busy',a.state='busy','priority',i.priority)
            ORDER BY i.id)
        FROM (
            SELECT b.*,CASE p.mode
                WHEN 'round_robin' THEN -coalesce(array_position(p.member_order,b.source_id),129)
                WHEN 'failover' THEN
                    -(row_number() OVER (ORDER BY array_position(p.member_order,b.source_id) NULLS LAST,b.source_id))::integer
                ELSE 0 END AS priority
            FROM relay_hosted.text_offer_supply(o) b WHERE b.id=ANY(coalesce(r.supply_items,ARRAY[o.inventory_id]))
        ) i
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cost_bound(r.input_bound,r.output_bound,i.input_rate,i.cached_rate,i.output_rate) cost) v
        CROSS JOIN LATERAL (SELECT relay_hosted.text_source_state(i.source_id,i.model,v.cost,clock_timestamp()) state) a
        WHERE a.state<>'blocked'
    ),'[]'::jsonb))
    FROM waiting r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_pool_rotation_changes p ON (p.operation_id,p.scope_id)=(r.rotation_operation_id,o.scope_id)
$$;
