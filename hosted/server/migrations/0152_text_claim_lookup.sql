-- A quote needs the entire pool. A claim normally needs one source, but
-- must still choose its newest compatible envelope BEFORE testing fences.
-- Restrict by source, never by the quoted item or rate. A NULL target means
-- all sources, including for the existing discovery and publication readers.
CREATE FUNCTION relay_hosted.text_compatible_supply(scope uuid, model_id text, inputs integer,
    outputs integer, multiplier integer, overhead integer, closure integer, fresh_only boolean, wire text,
    target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN QUERY
    WITH newest AS MATERIALIZED (
        SELECT DISTINCT ON (b.source_id) b AS binding,b.id,b.scope_id,b.source_id,b.model,
            least(b.valid_until,b.scope_expires_at) AS expiry
        FROM relay_hosted.text_supply_binding b
        JOIN relay_hosted.text_inventory i ON i.id=b.id AND i.wire_api=wire
        WHERE (b.scope_id,b.model,b.tokens_per_byte,b.overhead_tokens,b.close_after_s)
            =(scope,model_id,multiplier,overhead,closure)
            AND b.max_input_bytes>=inputs AND b.max_output_tokens>=outputs
            AND (target_source IS NULL OR b.source_id=target_source)
        ORDER BY b.source_id,b.checked_at DESC,b.id
    )
    SELECT (n.binding).* FROM newest n
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=n.scope_id
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=n.id
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,n.source_id)
    WHERE NOT fresh_only OR (n.expiry>statement_timestamp() AND NOT coalesce(v.paused,false)
        AND (a.item IS NULL OR (a.configured AND a.ready_until>statement_timestamp()))
        AND NOT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=n.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
            WHERE (b.installation_id,b.source_id,b.model)=(c.installation_id,n.source_id,n.model)));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_compatible_supply(scope uuid, model_id text, inputs integer,
    outputs integer, multiplier integer, overhead integer, closure integer, fresh_only boolean, wire text)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT * FROM relay_hosted.text_compatible_supply($1,$2,$3,$4,$5,$6,$7,$8,$9,NULL)
$$;

-- A failed probe narrows dispatch, not catalog visibility. Both read the
-- same fixed, tiered, cache-write and storage price constraints.
CREATE FUNCTION relay_hosted.text_offer_supply(o relay_hosted.text_offers, target_source uuid, check_probe boolean)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    SELECT i.* FROM relay_hosted.text_inventory anchor
    CROSS JOIN LATERAL relay_hosted.text_compatible_supply(o.scope_id,o.model,o.max_input_bytes,o.max_output_tokens,
        o.tokens_per_byte,o.overhead_tokens,o.close_after_s,true,anchor.wire_api,target_source) i
    JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(i.id,i.rate_revision)
    WHERE anchor.id=o.inventory_id AND p.input_rate<=o.input_rate AND p.output_rate<=o.output_rate
        AND p.cached_rate<=o.cached_rate
        AND CASE WHEN p.context_bands='[]' AND o.context_bands='[]' THEN NOT EXISTS(
            SELECT FROM relay_hosted.text_cache_sale_rates s JOIN relay_hosted.text_cache_purchase_rates c
                ON (c.item,c.revision)=(p.item,p.revision)
            WHERE s.offer_id=o.id AND (c.short_rate>s.short_rate OR c.long_rate>s.long_rate))
        ELSE relay_hosted.text_terms_fit(relay_hosted.text_offer_terms(o),relay_hosted.text_purchase_terms(p)) END
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates s
            JOIN relay_hosted.gemini_cache_purchase_rates c ON (c.item,c.revision)=(p.item,p.revision)
            WHERE s.offer_id=o.id AND (c.creation_rate>s.creation_rate OR c.storage_rate>s.storage_rate))
        AND (NOT check_probe OR NOT relay_hosted.source_probe_failed(i))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.affordable_text_offer_supply(o relay_hosted.text_offers)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT * FROM relay_hosted.text_offer_supply(o,NULL,false)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_offer_supply(o relay_hosted.text_offers)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT * FROM relay_hosted.text_offer_supply(o,NULL,true)
$$;

-- The account-only veto always covers the whole model. Only the live
-- candidate projection can be narrowed. Join the installation's grant once
-- instead of looking up the same (scope, source) twice per candidate.
CREATE FUNCTION relay_hosted.authorized_text_request_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz, target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources,control.installation_id,
            (r).account_only OR relay_hosted.automatic_account_only(r,o,$3) AS account_only
        FROM relay_hosted.service_control control
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE control.qualification_scope_ref=(o).scope_id
            AND coalesce(p.revision,0)=(r).supply_policy_revision
            AND relay_hosted.text_pool_model_enabled((o).scope_id,(o).model)
            AND relay_hosted.key_allows_model((r).key_id,(o).model)
            AND CASE WHEN p.primary_kind='subscription' THEN (r).websocket_features IS NULL
                AND cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(o,target_source,true) s
    JOIN relay_hosted.text_supply_members(r,o) m ON m.item=s.id
        AND (m.rate_revision IS NULL OR m.rate_revision=s.rate_revision)
    LEFT JOIN relay_hosted.source_grant_capacity g
        ON (g.installation_id,g.connection_id)=(p.installation_id,s.source_id) AND g.included
    WHERE (g.connection_id IS NULL OR (
        NOT EXISTS(SELECT FROM relay_hosted.source_grant_quota quota
            WHERE (quota.installation_id,quota.connection_id,quota.provider_revision)
                =(p.installation_id,s.source_id,s.provider_revision)
              AND greatest(quota.blocked_until_ms,
                (quota.model_deadlines->lower(s.model COLLATE "C")->>'blocked')::bigint)>extract(epoch FROM $3)*1000)
        AND (g.plan_connector IS NULL OR (relay_hosted.subscription_model(g.plan_connector,s.model)
            AND EXISTS(SELECT FROM relay_hosted.web_source_intakes w
                WHERE (w.installation_id,w.source_id,w.endpoint,w.plan_connector)=
                    (g.installation_id,g.connection_id,s.base_url,g.plan_connector)
                  AND w.committed_at IS NOT NULL AND w.edit_target IS NULL)))
        AND (r).websocket_features IS NULL AND (r).cache_policy=0 AND NOT s.uses_proxy
        AND EXISTS(SELECT FROM relay_hosted.text_purchase_rates price
            WHERE (price.item,price.revision)=(s.id,s.rate_revision)
            AND relay_hosted.text_terms_fit('{"input":0,"cached":0,"output":0,"short":0,"long":0}',
                relay_hosted.text_purchase_terms(price)))))
        AND (NOT p.account_only OR g.connection_id IS NOT NULL OR EXISTS(
            SELECT FROM relay_hosted.local_account_supply a WHERE a.item=s.id AND a.configured))
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_continuation_inputs c
            WHERE c.request_id=(r).id AND (c.item<>s.id OR NOT EXISTS(
                SELECT FROM relay_hosted.gemini_continuation_bindings b
                WHERE (b.parent_id,b.key_id)=(c.parent_id,(r).key_id) AND NOT b.ambiguous AND b.expires_at>$3)))
        AND ((r).websocket_features IS NOT NULL OR NOT (r).streaming OR relay_hosted.text_stream_available(s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.authorized_text_request_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT * FROM relay_hosted.authorized_text_request_supply(r,o,stamp,NULL)
$$;

-- A cooling member can cap the price of a DIFFERENT source. In that case
-- use the complete quote policy from 0072. Both the incident lookup and
-- the selected path see the same post-lock snapshot in this STABLE function.
CREATE FUNCTION relay_hosted.text_request_api_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz, target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF EXISTS(SELECT FROM relay_hosted.text_supplier_incidents f
        JOIN relay_hosted.text_supply_members(r,o) m ON m.item=f.item WHERE f.retry_at>stamp) THEN
        RETURN QUERY SELECT s.* FROM relay_hosted.text_request_api_supply(r,o,stamp) s
            WHERE s.source_id=target_source;
    ELSE
        RETURN QUERY SELECT * FROM relay_hosted.authorized_text_request_supply(r,o,stamp,target_source);
    END IF;
END $$;

REVOKE ALL ON FUNCTION
    relay_hosted.text_compatible_supply(uuid,text,integer,integer,integer,integer,integer,boolean,text,uuid),
    relay_hosted.text_offer_supply(relay_hosted.text_offers,uuid,boolean),
    relay_hosted.authorized_text_request_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid),
    relay_hosted.text_request_api_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid)
    FROM PUBLIC;
DROP FUNCTION relay_hosted.partner_item(uuid);

-- As in 0148, the permit is decided under the source, physical account
-- and workspace locks. Pass the source into the live recheck, not the quote.
CREATE OR REPLACE FUNCTION relay_hosted.claim_bound_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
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
            AND EXISTS(SELECT FROM relay_hosted.text_supply_members(r,o) m WHERE m.item=inventory
                AND (m.rate_revision IS NULL OR m.rate_revision=purchase_rev)) FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-account:'||a.capacity_key::text,0))
        FROM relay_hosted.local_account_sources a WHERE a.source_id=src AND a.capacity_key IS NOT NULL;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||space::text,0));
    stamp:=clock_timestamp();
    SELECT * INTO p FROM relay_hosted.text_request_api_supply(req,o,stamp,src) x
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
        backup_policy_revision,backup_exhaustion,included_evidence)
    VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound,
        CASE WHEN exhaustion IS NOT NULL THEN policy.revision END,exhaustion,
        relay_hosted.text_claim_evidence(installation,src,p.provider_revision,p.model,stamp));
    RETURN 'claimed';
END $$;
