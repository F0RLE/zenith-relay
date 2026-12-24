-- A grant has a distinct signed source for every model. Its physical permit
-- and its owner policy must not be duplicated by that projection. Keep the
-- opaque link for draining attempts even after the member leaves the roster.
ALTER TABLE relay_hosted.local_account_sources ADD COLUMN capacity_key uuid;
CREATE INDEX local_account_capacity ON relay_hosted.local_account_sources(capacity_key);
ALTER TABLE relay_hosted.local_account_supply ADD COLUMN pool_items uuid[];

-- The batch shape is part of the receipt. A retry cannot turn an old
-- single-source activation into a pool or confirm a different roster.
CREATE FUNCTION relay_hosted.activate_local_account_pool(origin text, tag bytea, model_id text,
    endpoint text, items jsonb) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE ids uuid[]; entry record; outcome text; revision bigint:=0;
BEGIN
    IF origin !~ '^https://localhost(:[0-9]+)?$'
        OR (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    IF jsonb_typeof(items)<>'array' OR jsonb_array_length(items) NOT BETWEEN 1 AND 128 THEN RETURN 'invalid'; END IF;
    SELECT array_agg((value->>'item')::uuid ORDER BY ordinality) INTO ids
        FROM jsonb_array_elements(items) WITH ORDINALITY;
    IF (SELECT count(DISTINCT id) FROM unnest(ids) id)<>cardinality(ids)
        OR EXISTS(SELECT FROM relay_hosted.local_account_supply a WHERE a.item=ids[1]
            AND a.pool_items IS DISTINCT FROM ids) THEN RETURN 'conflict'; END IF;
    FOR entry IN SELECT * FROM jsonb_to_recordset(items) r(item uuid,source uuid,terms jsonb) LOOP
        outcome:=relay_hosted.activate_local_account_supply(origin,tag,entry.item,entry.source,
            model_id,endpoint,entry.terms,revision);
        IF outcome IS DISTINCT FROM 'applied' THEN
            RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=coalesce(outcome,'invalid');
        END IF;
        -- Only the first item creates model access; the rest keep that tariff.
        revision:=1;
    END LOOP;
    UPDATE relay_hosted.local_account_supply a SET pool_items=ids WHERE a.item=ids[1] AND a.pool_items IS NULL;
    RETURN 'applied';
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.activate_local_account_pool(text,bytea,text,text,jsonb) FROM PUBLIC;

-- Only the explicit model-wide switch opts into later pool additions.
-- A manually attached single source cannot confer that permission.
CREATE FUNCTION relay_hosted.local_account_pool_models(origin text, tag bytea)
    RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE scope uuid; iid uuid;
BEGIN
    IF origin IS NULL OR tag IS NULL OR origin !~ '^https://localhost(:[0-9]+)?$'
        OR (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN NULL; END IF;
    SELECT c.qualification_scope_ref,c.installation_id INTO scope,iid
        FROM relay_hosted.service_control c JOIN relay_hosted.installations h ON h.id=c.installation_id
        WHERE h.public_origin=origin AND c.mode='qualification';
    IF scope IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(m),'[]') FROM (
        SELECT i.model,v.revision,array_agg(a.source_id) AS sources
        FROM relay_hosted.local_account_supply a JOIN relay_hosted.text_inventory i ON i.id=a.item
        JOIN relay_hosted.text_pool_model_access v ON (v.installation_id,v.model)=(iid,i.model)
        WHERE a.installation_id=iid AND i.scope_id=scope AND v.enabled AND i.valid_until>statement_timestamp()
        GROUP BY i.model,v.revision HAVING bool_or(a.pool_items IS NOT NULL)
    ) m);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.local_account_pool_models(text,bytea) FROM PUBLIC;
CREATE TABLE relay_hosted.local_account_rotation (
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions(id),
    capacity_key uuid NOT NULL,
    routes jsonb NOT NULL CHECK (jsonb_typeof(routes)='object'),
    policy jsonb NOT NULL CHECK (jsonb_typeof(policy)='object'
        AND policy ?& ARRAY['mode','priority','weight','slots']
        AND policy->>'mode' IN ('automatic','round_robin','weighted_round_robin','failover','subscription_expiry')
        AND (policy->>'weight')::integer BETWEEN 1 AND 100
        AND (policy->>'slots')::integer BETWEEN 1 AND 65536),
    PRIMARY KEY (scope_id,capacity_key)
);
REVOKE ALL ON relay_hosted.local_account_rotation FROM PUBLIC;

-- One snapshot publishes configuration, live eligibility and soft scheduling
-- evidence. No inventory, tariff, binding or dispatch authorization is created.
CREATE FUNCTION relay_hosted.refresh_local_account_supply(origin text, roster jsonb)
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE scope uuid; iid uuid; configured uuid[]; ready uuid[];
BEGIN
    SELECT c.qualification_scope_ref,c.installation_id INTO scope,iid
    FROM relay_hosted.installations h JOIN relay_hosted.service_control c ON c.installation_id=h.id
    WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$' AND c.mode='qualification';
    IF scope IS NULL THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('local-rotation:'||scope::text,0));
    INSERT INTO relay_hosted.local_account_rotation AS prior(scope_id,capacity_key,routes,policy)
        SELECT scope,p.physical,p.routes,p.policy
        FROM jsonb_to_recordset(roster) p(physical uuid,routes jsonb,policy jsonb)
    ON CONFLICT(scope_id,capacity_key) DO UPDATE SET routes=excluded.routes,policy=excluded.policy
        WHERE (prior.routes,prior.policy) IS DISTINCT FROM (excluded.routes,excluded.policy);
    DELETE FROM relay_hosted.local_account_rotation p WHERE p.scope_id=scope
        AND NOT EXISTS(SELECT FROM jsonb_array_elements(roster) m WHERE (m->>'physical')::uuid=p.capacity_key);
    UPDATE relay_hosted.local_account_sources a SET capacity_key=p.capacity_key
        FROM relay_hosted.local_account_rotation p
        WHERE p.scope_id=scope AND a.installation_id=iid AND a.capacity_key IS NULL
            AND (p.routes->>a.model)::uuid=a.source_id;
    -- A long request can span several heartbeats. Keep its lease only
    -- while a Hosted permit accounts for the full physical capacity.
    SELECT coalesce(array_agg(a.source_id),'{}'),
           coalesce(array_agg(a.source_id) FILTER (WHERE p.ready ? a.source_id::text
               OR (p.busy ? a.source_id::text AND relay_hosted.text_capacity_busy(a.source_id))),'{}')
        INTO configured,ready
    FROM jsonb_to_recordset(roster) p(physical uuid,routes jsonb,ready jsonb,busy jsonb)
    JOIN relay_hosted.local_account_sources a ON a.installation_id=iid AND a.capacity_key=p.physical
        AND (p.routes->>a.model)::uuid=a.source_id;
    PERFORM relay_hosted.refresh_local_account_supply(origin,configured,ready);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.refresh_local_account_supply(text,jsonb) FROM PUBLIC;

-- Between explicit pool admission and publication an enabled account can
-- veto paid routing, but can never serve via somebody else's grant. A
-- withdrawal of an already-published route remains an explicit owner action.
ALTER FUNCTION relay_hosted.automatic_account_only(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)
    RENAME TO admitted_account_only;
CREATE FUNCTION relay_hosted.automatic_account_only(r relay_hosted.text_requests,
    o relay_hosted.text_offers, stamp timestamptz) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT relay_hosted.admitted_account_only(r,o,stamp) OR (
        (r).websocket_features IS NULL AND (r).cache_policy=0
        AND (o).max_input_bytes<=1048576 AND (o).max_output_tokens<=16384
        AND ((o).tokens_per_byte,(o).overhead_tokens,(o).close_after_s)=(1,4096,65)
        AND EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=(o).inventory_id AND i.wire_api='responses')
        AND NOT EXISTS(SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
        AND EXISTS(SELECT FROM relay_hosted.local_account_rotation p
            WHERE p.scope_id=(o).scope_id AND p.routes ? (o).model
            AND NOT EXISTS(SELECT FROM relay_hosted.local_account_supply a
                JOIN relay_hosted.text_inventory i ON i.id=a.item AND i.scope_id=p.scope_id
                WHERE a.source_id=(p.routes->>(o).model)::uuid AND i.valid_until>stamp)))
$$;
REVOKE ALL ON FUNCTION relay_hosted.automatic_account_only(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)
    FROM PUBLIC;

CREATE FUNCTION relay_hosted.text_capacity_busy(src uuid) RETURNS boolean
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE physical uuid; slots integer;
BEGIN
    SELECT a.capacity_key,coalesce((p.policy->>'slots')::integer,1) INTO physical,slots
        FROM relay_hosted.local_account_sources a
        JOIN relay_hosted.service_control c ON c.installation_id=a.installation_id
        LEFT JOIN relay_hosted.local_account_rotation p
            ON (p.scope_id,p.capacity_key)=(c.qualification_scope_ref,a.capacity_key)
        WHERE a.source_id=src;
    IF physical IS NULL THEN RETURN relay_hosted.text_source_in_flight(src); END IF;
    RETURN EXISTS(
        SELECT FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        JOIN relay_hosted.local_account_sources s ON s.source_id=coalesce(i.source_id,o.source_id)
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain') AND s.capacity_key=physical
        OFFSET slots-1);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_capacity_busy(uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.text_source_state(src uuid, model_id text, cost bigint, stamp timestamptz) RETURNS text
    LANGUAGE sql STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE
    WHEN EXISTS(SELECT FROM relay_hosted.text_route_waits w WHERE (w.source_id,w.model)=(src,model_id) AND w.not_before>stamp)
        THEN 'blocked'
    WHEN relay_hosted.text_probe_in_flight(src) OR relay_hosted.text_capacity_busy(src) THEN 'busy'
    WHEN EXISTS (
        SELECT FROM (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c
            WHERE c.source_id=src ORDER BY c.revision DESC LIMIT 1) cap
        LEFT JOIN relay_hosted.text_purchase_periods m ON m.source_id=src
            AND m.month_utc=date_trunc('month',stamp AT TIME ZONE 'UTC')::date
        WHERE cap.limit_micro_usd IS NOT NULL AND (
            coalesce(m.unpriced,false) OR coalesce(m.accounted_micro_usd+m.outstanding_micro_usd,0)+cost>cap.limit_micro_usd)
    ) THEN 'blocked'
    ELSE 'ready' END
$$;

-- A candidate remains a quote for this exact hold. Only return worker hints
-- for the matching local binding, never for a similarly named API route.
CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(origin text, rid uuid, aid uuid, kid uuid, tag bytea) RETURNS jsonb
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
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
            || CASE WHEN m.capacity_key IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('account',
                m.policy||jsonb_build_object('physical',m.capacity_key)) END ORDER BY i.id)
        FROM (
            SELECT b AS binding,b.*,CASE p.mode
                WHEN 'round_robin' THEN -coalesce(array_position(p.member_order,b.source_id),129)
                WHEN 'failover' THEN
                    -(row_number() OVER (ORDER BY array_position(p.member_order,b.source_id) NULLS LAST,b.source_id))::integer
                ELSE 0 END AS priority
            FROM relay_hosted.text_request_api_supply(r,o,statement_timestamp()) b
        ) i
        LEFT JOIN relay_hosted.local_account_supply l ON (l.item,l.source_id)=(i.id,i.source_id)
        LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=l.source_id
        LEFT JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=(o.scope_id,s.capacity_key)
            AND (m.routes->>i.model)::uuid=i.source_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_request_purchase_bound(i.binding,r,statement_timestamp()) cost) v
        CROSS JOIN LATERAL (SELECT relay_hosted.text_source_state(i.source_id,i.model,v.cost,clock_timestamp()) state) a
        WHERE a.state<>'blocked'
    ),'[]'::jsonb))
    FROM waiting r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_pool_rotation_changes p ON (p.operation_id,p.scope_id)=(r.rotation_operation_id,o.scope_id)
$$;

-- Serialize claims across worker processes, not just within RotationEngine.
-- Keep the existing source lock for edits. A fresh READ COMMITTED statement
-- after taking the account lock sees the previous worker's committed permit.
CREATE OR REPLACE FUNCTION relay_hosted.claim_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE proof bytea; o relay_hosted.text_offers; req relay_hosted.text_requests; p relay_hosted.text_supply_binding;
    stamp timestamptz; key_expires timestamptz; purchase_bound bigint; state text; installation uuid;
    policy relay_hosted.text_supply_policies; exhaustion jsonb; is_thread boolean;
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
    PERFORM pg_advisory_xact_lock(hashtextextended('text-account:'||a.capacity_key::text,0))
        FROM relay_hosted.local_account_sources a WHERE a.source_id=src AND a.capacity_key IS NOT NULL;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||space::text,0));
    stamp:=clock_timestamp();
    SELECT * INTO p FROM relay_hosted.text_request_api_supply(req,o,stamp) x
        WHERE x.id=inventory AND x.source_id=src AND x.rate_revision=purchase_rev;
    IF NOT FOUND OR req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp) THEN RETURN 'denied'; END IF;
    is_thread:=p.base_url LIKE '%/v1/messages'
        AND EXISTS(SELECT FROM relay_hosted.text_message_threads t WHERE t.request_id=rid);
    purchase_bound:=relay_hosted.text_request_purchase_bound(p,req,stamp);
    state:=relay_hosted.text_source_state(src,p.model,purchase_bound,stamp);
    IF state='busy' THEN RETURN 'busy'; END IF;
    IF state IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    IF relay_hosted.text_workspace_dispatch_full(space)
        OR relay_hosted.text_dispatch_preceded(origin,req,src,installation,stamp) THEN RETURN 'busy'; END IF;
    stamp:=clock_timestamp();
    IF req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp)
        OR ((req.cache_policy<>0 OR req.websocket_features IS NOT NULL OR is_thread) AND
            relay_hosted.text_request_purchase_bound(p,req,stamp) IS DISTINCT FROM purchase_bound)
        OR relay_hosted.text_source_state(src,p.model,purchase_bound,stamp) IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    policy:=relay_hosted.current_text_supply_policy(o.scope_id,o.model);
    IF policy.primary_kind='subscription' THEN
        IF req.cache_policy<>0 OR req.websocket_features IS NOT NULL OR is_thread THEN RETURN 'denied'; END IF;
        exhaustion:=relay_hosted.text_subscription_exhaustion(o.id,req.streaming,stamp);
        IF exhaustion IS NULL THEN RETURN 'denied'; END IF;
    END IF;
    UPDATE relay_hosted.text_requests SET execution='dispatched',claimed_at=stamp,dispatch_wait_until=NULL WHERE id=rid;
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd,
        backup_policy_revision,backup_exhaustion)
    VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound,
        CASE WHEN exhaustion IS NOT NULL THEN policy.revision END,exhaustion);
    RETURN 'claimed';
END $$;
