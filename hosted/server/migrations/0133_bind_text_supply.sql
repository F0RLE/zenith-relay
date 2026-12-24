-- Consumers move first. A missing set must never turn into permission
-- to use the listing's anchor. Only legacy rows have that convention.
CREATE OR REPLACE FUNCTION relay_hosted.authorized_text_request_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources,
            (r).account_only OR relay_hosted.automatic_account_only(r,o,$3) AS account_only
        FROM (SELECT 1) singleton
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE coalesce(p.revision,0)=(r).supply_policy_revision
            AND relay_hosted.text_pool_model_enabled((o).scope_id,(o).model)
            AND relay_hosted.key_allows_model((r).key_id,(o).model)
            AND CASE WHEN p.primary_kind='subscription' THEN (r).websocket_features IS NULL
                AND cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s
    JOIN relay_hosted.text_supply_members(r,o) m ON m.item=s.id
        AND (m.rate_revision IS NULL OR m.rate_revision=s.rate_revision)
    WHERE (NOT relay_hosted.partner_item(s.id) OR (
        NOT EXISTS(SELECT FROM relay_hosted.source_grant_quota quota
            JOIN relay_hosted.service_control control ON control.installation_id=quota.installation_id
            WHERE control.qualification_scope_ref=(o).scope_id AND quota.connection_id=s.source_id
              AND quota.provider_revision=s.provider_revision
              AND greatest(quota.blocked_until_ms,
                (quota.model_deadlines->lower(s.model COLLATE "C")->>'blocked')::bigint)>extract(epoch FROM $3)*1000)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity g
            JOIN relay_hosted.service_control c ON c.installation_id=g.installation_id
            WHERE c.qualification_scope_ref=(o).scope_id AND g.connection_id=s.source_id
              AND g.plan_connector IS NOT NULL AND (
                NOT relay_hosted.subscription_model(g.plan_connector,s.model)
                OR NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w
                    WHERE (w.installation_id,w.source_id,w.endpoint,w.plan_connector)=
                        (g.installation_id,g.connection_id,s.base_url,g.plan_connector)
                      AND w.committed_at IS NOT NULL AND w.edit_target IS NULL)))
        AND (r).websocket_features IS NULL AND (r).cache_policy=0 AND NOT s.uses_proxy
        AND EXISTS(SELECT FROM relay_hosted.text_purchase_rates price
            WHERE (price.item,price.revision)=(s.id,s.rate_revision)
            AND relay_hosted.text_terms_fit('{"input":0,"cached":0,"output":0,"short":0,"long":0}',
                relay_hosted.text_purchase_terms(price)))))
        AND (NOT p.account_only OR relay_hosted.partner_item(s.id) OR EXISTS(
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

-- This is the inner claim shared by the direct and shared-proxy paths.
-- Check membership before taking the source permit, then repeat the full
-- policy/quote check after the locks. Keep the original grant evidence.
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
        backup_policy_revision,backup_exhaustion,included_evidence)
    VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound,
        CASE WHEN exhaustion IS NOT NULL THEN policy.revision END,exhaustion,(
            SELECT (CASE WHEN EXISTS(
                SELECT FROM relay_hosted.source_grant_quota q
                WHERE (q.installation_id,q.connection_id,q.provider_revision)=(installation,src,p.provider_revision)
                  AND greatest(q.positive_until_ms,(q.model_deadlines->''->>'positive')::bigint,
                      (q.model_deadlines->lower(p.model COLLATE "C")->>'positive')::bigint)
                      >extract(epoch FROM stamp)*1000
            ) THEN CASE g.plan_connector WHEN 'minimax_plan' THEN 'key_plan_remains'
                WHEN 'kimi_code' THEN 'key_subscription_usage' ELSE 'subscription_usage' END
                WHEN g.plan_connector IS NOT NULL THEN 'subscription_key' ELSE 'grant' END)::relay_hosted.included_evidence
            FROM relay_hosted.source_grant_capacity g
            WHERE (g.installation_id,g.connection_id)=(installation,src) AND g.included));
    RETURN 'claimed';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_gemini_continuation(origin text, kid uuid, proof bytea, op bytea,
    body_tag bytea, claim_tag bytea, model_id text, input_len integer, output_cap integer,
    wants_stream boolean, resume_tag bytea, target uuid)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint,upstream_name text)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE w uuid; o relay_hosted.text_offers; parent uuid; parent_item uuid; prior_cap integer; exhausted boolean; sized bigint;
BEGIN
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    PERFORM FROM relay_hosted.wallets a WHERE a.workspace_id=w FOR NO KEY UPDATE;
    SELECT prior.result,prior.rid INTO result,rid
    FROM relay_hosted.key_text_repeat(origin,kid,proof,op,body_tag,wants_stream) prior;
    IF FOUND THEN RETURN NEXT; RETURN; END IF;
    o:=relay_hosted.gemini_cache_offer(origin,w,model_id);
    PERFORM FROM relay_hosted.text_model_rules m
        WHERE m.id=o.inventory_id AND m.last_offer=o.id AND m.enabled FOR SHARE;
    IF NOT FOUND THEN result:='gemini_continuation'; RETURN NEXT; RETURN; END IF;
    SELECT r.id,p.item,r.output_bound,b.exhausted INTO parent,parent_item,prior_cap,exhausted
    FROM relay_hosted.gemini_continuation_bindings b
    JOIN relay_hosted.text_requests r ON r.id=b.parent_id
    JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id AND e.outcome='incomplete'
    JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
    JOIN relay_hosted.text_offer_supply(o) route ON route.id=p.item
    WHERE (b.key_id,b.token_tag)=(kid,resume_tag) AND NOT b.ambiguous AND b.expires_at>clock_timestamp()
        AND (r.workspace_id,r.key_id)=(w,kid)
        AND e.observed_at<r.close_by AND coalesce(e.output_tokens,0)<=r.output_bound
        AND coalesce(e.input_tokens,0)<=r.input_bound
        AND (NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks sc WHERE sc.inventory_id=p.item));
    IF NOT FOUND OR output_cap IS NULL OR output_cap>o.max_output_tokens
        OR (CASE WHEN exhausted THEN output_cap<=prior_cap ELSE output_cap<>prior_cap END) THEN
        result:='gemini_continuation'; RETURN NEXT; RETURN;
    END IF;
    sized:=input_len::bigint+(prior_cap::bigint+o.tokens_per_byte-1)/o.tokens_per_byte;
    IF input_len NOT BETWEEN 1 AND o.max_input_bytes OR sized>o.max_input_bytes THEN
        result:='gemini_continuation'; RETURN NEXT; RETURN;
    END IF;
    BEGIN
        IF target IS NULL THEN
            SELECT x.* INTO result,rid,attempt,space,epoch,held,offer,tariff
            FROM relay_hosted.reserve_published_text(origin,kid,proof,op,body_tag,claim_tag,model_id,sized::integer,
                output_cap,wants_stream,'gemini',NULL,0::smallint,NULL) x;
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

-- Covers ordinary holds and the separate Gemini storage writer. Older
-- rows and pre-array inserts with no explicit candidates stay untouched.
CREATE FUNCTION relay_hosted.pin_text_supply_set() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE scope uuid;
BEGIN
    SELECT scope_id INTO STRICT scope FROM relay_hosted.text_offers WHERE id=NEW.offer_id;
    IF NEW.supply_set_id IS NOT NULL THEN
        IF NEW.supply_items IS NOT NULL OR NOT EXISTS(SELECT FROM relay_hosted.text_supply_sets s
            WHERE (s.id,s.scope_id)=(NEW.supply_set_id,scope)) THEN
            RAISE EXCEPTION 'invalid supply reference' USING ERRCODE='22023';
        END IF;
    ELSE
        NEW.supply_set_id:=relay_hosted.intern_text_supply(scope,NEW.supply_items);
        NEW.supply_items:=NULL;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER pin_text_supply_set BEFORE INSERT ON relay_hosted.text_requests
    FOR EACH ROW WHEN (NEW.supply_items IS NOT NULL OR NEW.supply_set_id IS NOT NULL)
    EXECUTE FUNCTION relay_hosted.pin_text_supply_set();
REVOKE ALL ON FUNCTION relay_hosted.pin_text_supply_set() FROM PUBLIC;
