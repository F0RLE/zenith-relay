-- Restrict dispatch without rewriting the immutable reservation.
CREATE TABLE relay_hosted.gemini_continuation_inputs (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests,
    item uuid NOT NULL REFERENCES relay_hosted.text_inventory
);
CREATE TRIGGER sealed_gemini_continuation_input BEFORE UPDATE OR DELETE ON relay_hosted.gemini_continuation_inputs
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE OR REPLACE FUNCTION relay_hosted.text_request_api_supply(r relay_hosted.text_requests,o relay_hosted.text_offers,stamp timestamptz)
RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources FROM (SELECT 1) singleton
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE coalesce(p.revision,0)=(r).supply_policy_revision
            AND CASE WHEN p.primary_kind='subscription' THEN (r).websocket_features IS NULL
                AND cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s
    WHERE s.id=ANY(coalesce((r).supply_items,ARRAY[(o).inventory_id]))
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_continuation_inputs c
            WHERE c.request_id=(r).id AND c.item<>s.id)
        AND ((r).websocket_features IS NOT NULL OR NOT (r).streaming OR
            EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;

-- A lost continuation never needs a new hold to recover an existing receipt.
CREATE FUNCTION relay_hosted.key_text_repeat(origin text,kid uuid,proof bytea,op bytea,
    body_tag bytea,wants_stream boolean)
RETURNS TABLE(result text,rid uuid) LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT CASE WHEN r.input_tag<>$5 OR r.streaming<>$6 THEN 'conflict'
        WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END,
        CASE WHEN r.input_tag=$5 AND r.streaming=$6 THEN r.id END
    FROM relay_hosted.text_requests r
    WHERE (r.workspace_id,r.key_id,r.operation_tag)=(relay_hosted.qualified_key_workspace($1,$2,$3),$2,$4)
$$;

REVOKE ALL ON FUNCTION relay_hosted.key_text_repeat(text,uuid,bytea,bytea,bytea,boolean) FROM PUBLIC;

CREATE FUNCTION relay_hosted.reserve_gemini_continuation(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,
    claim_tag bytea,model_id text,input_len integer,output_cap integer,wants_stream boolean,parent uuid,target uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint,upstream_name text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; o relay_hosted.text_offers; parent_item uuid; prior_cap integer; sized bigint;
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

    SELECT p.item,r.output_bound INTO parent_item,prior_cap
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id AND e.outcome='incomplete'
    JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
    JOIN relay_hosted.text_offer_supply(o) route ON route.id=p.item
    WHERE (r.id,r.workspace_id,r.key_id)=(parent,w,kid)
        AND e.observed_at<r.close_by AND coalesce(e.output_tokens,0)<=r.output_bound
        AND coalesce(e.input_tokens,0)<=r.input_bound
        AND (NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks sc WHERE sc.inventory_id=p.item));
    -- Resumed generation can include earlier output as implicit input.
    -- Retain the full new (cumulative) output cap; meter only reported usage.
    IF NOT FOUND OR output_cap<prior_cap OR output_cap>o.max_output_tokens THEN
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
            INSERT INTO relay_hosted.gemini_continuation_inputs(request_id,item)
                SELECT r.id,parent_item FROM relay_hosted.text_requests r
                WHERE r.id=rid AND parent_item=ANY(r.supply_items);
            IF NOT FOUND THEN RAISE SQLSTATE 'P0131'; END IF;
        END IF;
    EXCEPTION WHEN SQLSTATE 'P0131' THEN
        -- Roll back the hold as well if the supplier withdrew during admission.
        result:='gemini_continuation'; rid:=NULL;
    END;
    RETURN NEXT;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.reserve_gemini_continuation(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,uuid,uuid) FROM PUBLIC;
