-- The dispatch lease is short-lived. Losing it, or a control worker, is not
-- affirmative evidence that the owner removed the account from the pool.
ALTER TABLE relay_hosted.local_account_supply ADD COLUMN configured boolean NOT NULL DEFAULT true;
CREATE FUNCTION relay_hosted.refresh_local_account_supply(origin text, configured_ids uuid[], ready uuid[])
    RETURNS void LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    UPDATE relay_hosted.local_account_supply a
    SET configured=(a.source_id=ANY(configured_ids)),
        ready_until=CASE WHEN a.source_id=ANY(configured_ids) AND a.source_id=ANY(ready)
            THEN statement_timestamp()+interval '15 seconds' ELSE '-infinity'::timestamptz END
    FROM relay_hosted.installations h, relay_hosted.service_control c, relay_hosted.text_inventory i
    WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
        AND h.id=a.installation_id AND c.installation_id=h.id AND c.mode='qualification'
        AND i.id=a.item AND i.scope_id=c.qualification_scope_ref AND i.valid_until>statement_timestamp()
        AND (a.configured IS DISTINCT FROM (a.source_id=ANY(configured_ids))
            OR a.ready_until>statement_timestamp() OR a.source_id=ANY(ready))
$$;
REVOKE ALL ON FUNCTION relay_hosted.refresh_local_account_supply(text,uuid[],uuid[]) FROM PUBLIC;

-- A legacy two-argument heartbeat may extend readiness, not membership.
CREATE OR REPLACE FUNCTION relay_hosted.text_inventory_fenced(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_generation_fenced($1) OR EXISTS (
        SELECT FROM relay_hosted.local_account_supply a
        WHERE a.item=$1 AND (NOT a.configured OR a.ready_until<=statement_timestamp()))
$$;

-- Check admission and transport compatibility, not current readiness, balance,
-- cooldown or price. The local adapter serves ordinary Responses JSON and SSE;
-- it cannot take over an external WebSocket or explicit cache-write contract.
CREATE FUNCTION relay_hosted.automatic_account_only(r relay_hosted.text_requests,
    o relay_hosted.text_offers, stamp timestamptz) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT (r).websocket_features IS NULL AND (r).cache_policy=0
        AND NOT EXISTS(SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
        AND EXISTS(
            SELECT FROM relay_hosted.local_account_supply a
            JOIN relay_hosted.text_inventory i ON (i.id,i.source_id)=(a.item,a.source_id)
            JOIN relay_hosted.text_inventory anchor ON anchor.id=(o).inventory_id AND anchor.wire_api=i.wire_api
            JOIN relay_hosted.text_model_rules m ON m.id=i.id AND m.admitted
            LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(a.installation_id,a.source_id)
            WHERE a.configured AND i.scope_id=(o).scope_id AND i.model=(o).model
                AND (i.tokens_per_byte,i.overhead_tokens,i.close_after_s)
                    =((o).tokens_per_byte,(o).overhead_tokens,(o).close_after_s)
                AND i.max_input_bytes>=(o).max_input_bytes AND i.max_output_tokens>=(o).max_output_tokens
                AND i.valid_until>$3 AND i.inventory_epoch=coalesce(v.inventory_epoch,0)
                AND NOT coalesce(v.paused,false) AND NOT relay_hosted.text_generation_fenced(i.id)
                AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
                    WHERE (b.installation_id,b.source_id,b.model)=(a.installation_id,a.source_id,i.model)))
$$;
REVOKE ALL ON FUNCTION relay_hosted.automatic_account_only(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)
    FROM PUBLIC;

-- A waiting hold can lose routes but never acquire permission to buy an API
-- after losing its account. New accounts can still veto a pending API claim.
ALTER TABLE relay_hosted.text_requests ADD COLUMN account_only boolean NOT NULL DEFAULT false;
CREATE TRIGGER immutable_account_boundary BEFORE UPDATE OF account_only ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE OR REPLACE FUNCTION relay_hosted.pin_text_pool_rotation() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE o relay_hosted.text_offers;
BEGIN
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=NEW.offer_id;
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('text-pool-rotation:'||o.scope_id::text,0));
    NEW.rotation_operation_id:=(relay_hosted.current_text_pool_rotation(o.scope_id)).operation_id;
    NEW.account_only:=relay_hosted.automatic_account_only(NEW::relay_hosted.text_requests,o,statement_timestamp());
    RETURN NEW;
END $$;

-- All workers and the physical claim use this same narrowed set. Leave the
-- existing key, supply consent, backup proof and continuation filters intact.
CREATE OR REPLACE FUNCTION relay_hosted.text_request_api_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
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
    WHERE s.id=ANY(coalesce((r).supply_items,ARRAY[(o).inventory_id]))
        AND (NOT p.account_only OR EXISTS(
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

-- A busy supplier needs the same ranking evidence as a ready one to qualify
-- for the single bounded recheck. Neither this hint nor its estimate is a permit.
CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea,
    warm_item uuid, price_revision bigint, prior_reads bigint
) RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE
    choices jsonb;
    idx integer;
    sized integer;
    outputs integer;
    terms jsonb;
    estimate bigint;
BEGIN
    choices := relay_hosted.request_text_candidates(origin,rid,aid,kid,tag);
    IF choices IS NULL OR choices->>'mode'<>'automatic' OR prior_reads<=0 THEN
        RETURN choices;
    END IF;
    SELECT ordinality-1 INTO idx FROM jsonb_array_elements(choices->'items') WITH ORDINALITY c
    WHERE c.value->>'item'=warm_item::text AND c.value->>'rate_revision'=price_revision::text;
    IF idx IS NULL THEN RETURN choices; END IF;

    SELECT r.input_bound,r.output_bound,relay_hosted.text_purchase_terms(p)
        INTO sized,outputs,terms
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(warm_item,price_revision)
    JOIN relay_hosted.text_inventory i ON i.id=p.item
    WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=(rid,aid,kid,tag)
        AND i.wire_api='responses' AND r.cache_policy=0 AND r.websocket_features IS NULL
        AND r.input_bound>=prior_reads;
    IF NOT FOUND THEN RETURN choices; END IF;

    SELECT max(relay_hosted.text_cost_bound(n,outputs,(rates->>'input')::numeric,
        (rates->>'cached')::numeric,(rates->>'output')::numeric)
        - floor(least(n,prior_reads)*greatest(0,(rates->>'input')::numeric-(rates->>'cached')::numeric)))
    INTO estimate
    FROM (
        SELECT edge,least(sized,lead(edge) OVER (ORDER BY edge)) AS n
        FROM relay_hosted.text_price_edges(terms,'{}') edge
    ) bounds
    CROSS JOIN LATERAL (SELECT relay_hosted.text_price_at(terms,edge::bigint+1) AS rates) price
    WHERE edge=0 OR edge<sized;
    IF estimate IS NULL OR estimate<0 THEN RETURN choices; END IF;
    RETURN jsonb_set(choices,ARRAY['items',idx::text,'rank_cost'],to_jsonb(estimate));
END $$;
