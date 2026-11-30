-- Keep the keyed fingerprint briefly; the parent's immutable receipt and
-- purchase permit identify the output budget, epoch, and qualified supplier.
CREATE TABLE relay_hosted.gemini_continuation_bindings (
    key_id uuid NOT NULL REFERENCES relay_hosted.customer_keys,
    token_tag bytea NOT NULL CHECK (octet_length(token_tag)=32),
    parent_id uuid NOT NULL UNIQUE REFERENCES relay_hosted.text_requests,
    exhausted boolean NOT NULL,
    expires_at timestamptz NOT NULL,
    ambiguous boolean NOT NULL DEFAULT false,
    PRIMARY KEY(key_id,token_tag)
);
CREATE INDEX gemini_continuation_expiry ON relay_hosted.gemini_continuation_bindings(expires_at);

ALTER TABLE relay_hosted.gemini_continuation_inputs ADD COLUMN parent_id uuid REFERENCES relay_hosted.text_requests;

CREATE FUNCTION relay_hosted.capture_gemini_continuation_terminal(oid uuid,rid uuid,aid uuid,kind text,
    inputs bigint,cached bigint,outputs bigint,elapsed integer,cache jsonb,resume_tag bytea,hit_limit boolean)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz;
BEGIN
    IF kind IS DISTINCT FROM 'incomplete' OR octet_length(resume_tag) IS DISTINCT FROM 32 OR hit_limit IS NULL THEN
        RETURN false;
    END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,elapsed,NULL,NULL,cache) THEN
        RETURN false;
    END IF;
    stamp:=clock_timestamp();
    INSERT INTO relay_hosted.gemini_continuation_bindings AS prior(key_id,token_tag,parent_id,exhausted,expires_at)
    SELECT r.key_id,resume_tag,r.id,hit_limit,e.observed_at+interval '5 minutes'
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
    JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
    JOIN relay_hosted.text_inventory i ON i.id=p.item AND i.wire_api='gemini'
    WHERE r.id=rid AND e.observed_at<r.close_by AND e.observed_at+interval '5 minutes'>stamp
    ON CONFLICT (key_id,token_tag) DO UPDATE SET
        parent_id=CASE WHEN prior.expires_at<=stamp THEN EXCLUDED.parent_id ELSE prior.parent_id END,
        exhausted=CASE WHEN prior.expires_at<=stamp THEN EXCLUDED.exhausted ELSE prior.exhausted END,
        expires_at=greatest(prior.expires_at,EXCLUDED.expires_at),
        ambiguous=prior.expires_at>stamp
    WHERE prior.expires_at<=stamp OR (prior.parent_id,prior.exhausted) IS DISTINCT FROM (EXCLUDED.parent_id,EXCLUDED.exhausted);
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.purge_gemini_continuations()
RETURNS void LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    DELETE FROM relay_hosted.gemini_continuation_bindings WHERE parent_id IN (
        SELECT parent_id FROM relay_hosted.gemini_continuation_bindings WHERE expires_at<=statement_timestamp()
        ORDER BY expires_at LIMIT 512 FOR UPDATE SKIP LOCKED
    )
$$;

-- Both candidate projection and the physical send fence use this predicate.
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
            WHERE c.request_id=(r).id AND (c.item<>s.id OR NOT EXISTS(
                SELECT FROM relay_hosted.gemini_continuation_bindings b
                WHERE (b.parent_id,b.key_id)=(c.parent_id,(r).key_id) AND NOT b.ambiguous AND b.expires_at>$3)))
        AND ((r).websocket_features IS NOT NULL OR NOT (r).streaming OR
            EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;

DROP FUNCTION relay_hosted.reserve_gemini_continuation(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,uuid,uuid);

CREATE FUNCTION relay_hosted.reserve_gemini_continuation(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,
    claim_tag bytea,model_id text,input_len integer,output_cap integer,wants_stream boolean,resume_tag bytea,target uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint,upstream_name text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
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
    -- The provider can include previous output as input on the next hop.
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
                WHERE r.id=rid AND parent_item=ANY(r.supply_items);
            IF NOT FOUND THEN RAISE SQLSTATE 'P0131'; END IF;
        END IF;
    EXCEPTION WHEN SQLSTATE 'P0131' THEN
        -- Roll back the hold if its supply no longer includes the parent.
        result:='gemini_continuation'; rid:=NULL;
    END;
    RETURN NEXT;
END $$;

REVOKE ALL ON FUNCTION
    relay_hosted.reserve_gemini_continuation(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,bytea,uuid),
    relay_hosted.capture_gemini_continuation_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,jsonb,bytea,boolean),
    relay_hosted.purge_gemini_continuations() FROM PUBLIC;
