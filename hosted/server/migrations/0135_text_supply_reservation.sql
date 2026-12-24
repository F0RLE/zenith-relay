-- A cache hit proves non-emptiness only. A miss (including after a crash)
-- has the same semantics as a cold installation. Discovery still ignores
-- transient probe failures, unlike dispatch.
CREATE OR REPLACE VIEW relay_hosted.active_text_listings AS
SELECT h.public_origin,r.id AS item,o.id,o.scope_id,o.source_id,o.provider_revision,
    o.base_url,o.model,o.revision,o.max_input_bytes,o.max_output_tokens,o.tokens_per_byte,
    o.overhead_tokens,o.input_rate,o.cached_rate,o.output_rate,o.close_after_s,o.created_at,
    o.inventory_id,o.sale_review_revision
FROM relay_hosted.text_model_rules r
JOIN relay_hosted.text_offers o ON o.id=r.last_offer AND o.inventory_id=r.id
JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.mode='qualification'
JOIN relay_hosted.installations h ON h.id=s.installation_id
WHERE r.enabled AND r.admitted
    AND relay_hosted.text_pool_model_enabled(o.scope_id,o.model)
    AND NOT relay_hosted.model_publication_due(h.id,o.model,false,clock_timestamp())
    AND relay_hosted.listed_text_supply(o,false)
    AND CASE WHEN (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
        THEN relay_hosted.text_offer_has_subscription(o.id,statement_timestamp()) ELSE true END;

CREATE OR REPLACE FUNCTION relay_hosted.lock_text_authority(origin text, oid uuid, kid uuid, proof bytea) RETURNS uuid
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE space uuid; until_at timestamptz; offer_scope uuid; offer_model text;
BEGIN
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT least(k.expires_at,q.expires_at),o.scope_id,o.model INTO until_at,offer_scope,offer_model
    FROM relay_hosted.customer_keys k JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id
    JOIN relay_hosted.text_offers o ON o.id=oid AND o.scope_id=q.id
    JOIN relay_hosted.text_model_rules r ON r.id=o.inventory_id AND o.revision>=r.first_live_revision
    WHERE k.id=kid AND k.workspace_id=space AND k.verifier=proof AND k.revoked_at IS NULL
        AND (k.allowed_models IS NULL OR o.model=ANY(k.allowed_models))
        AND r.admitted AND r.enabled FOR SHARE OF k,r;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(offer_scope,offer_model));
    IF until_at<=clock_timestamp() OR NOT relay_hosted.text_pool_model_enabled(offer_scope,offer_model)
        OR NOT EXISTS(SELECT FROM relay_hosted.text_offers o WHERE o.id=oid AND relay_hosted.listed_text_supply(o,true))
        THEN RETURN NULL; END IF;
    IF (relay_hosted.current_text_supply_policy(offer_scope,offer_model)).primary_kind='subscription'
        AND NOT relay_hosted.text_offer_has_subscription(oid,clock_timestamp()) THEN RETURN NULL; END IF;
    RETURN space;
END $$;

-- Ordinary HTTP turns share the exact set. Cache writes and WebSocket
-- features require workspace evidence and retain the per-turn intersection.
CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text, oid uuid, kid uuid, proof bytea, op bytea, body_tag bytea,
    claim_tag bytea, requested_model text, input_bytes integer, output_cap integer, wants_stream boolean,
    parent_request uuid, policy smallint, features smallint)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply relay_hosted.text_supply_cache; selected uuid[]; installation uuid; parent_item uuid; wire text; terms jsonb;
    parent_bound integer:=0; parent_policy smallint:=0; passive smallint:=0;
BEGIN
    SELECT * INTO o FROM relay_hosted.text_offers WHERE id=oid;
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT w.available_micro_usd INTO STRICT balance FROM relay_hosted.wallets w WHERE w.workspace_id=space FOR NO KEY UPDATE;
    IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    IF op IS NOT NULL THEN
        SELECT * INTO r FROM relay_hosted.text_requests x WHERE (x.workspace_id,x.key_id,x.operation_tag)=(space,kid,op);
        IF FOUND THEN
            IF r.input_tag IS DISTINCT FROM body_tag OR r.streaming IS DISTINCT FROM wants_stream
                OR r.websocket_features IS DISTINCT FROM features THEN result:='conflict';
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
    IF features IS NOT NULL AND (features NOT BETWEEN 0 AND 31 OR NOT wants_stream OR wire<>'responses'
        OR (features&1<>0)<>(parent_request IS NOT NULL) OR (features&24<>0)<>(output_cap=0)
        OR (features&16<>0 AND coalesce(policy,0) NOT BETWEEN 1 AND 3)) THEN
        result:='websocket_unavailable'; RETURN NEXT; RETURN;
    END IF;
    IF policy IS NULL OR policy NOT BETWEEN 0 AND 4 OR (policy=4 AND wire<>'responses')
        OR (policy<>0 AND wire NOT IN ('responses','messages'))
        OR (features IS NULL AND output_cap=0 AND (wants_stream OR parent_request IS NOT NULL OR policy NOT BETWEEN 1 AND 3)) THEN
        result:='cache_unavailable'; RETURN NEXT; RETURN;
    END IF;
    IF parent_request IS NOT NULL THEN
        SELECT p.item,CASE WHEN features IS NULL THEN 0 ELSE x.input_bound+x.output_bound END,x.cache_policy
        INTO parent_item,parent_bound,parent_policy
        FROM relay_hosted.text_requests x JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=x.attempt_id
        WHERE (x.id,x.workspace_id,x.key_id,x.authority_epoch)=(parent_request,space,kid,epoch)
            AND x.execution='completed' AND x.streaming AND (x.websocket_features IS NULL)=(features IS NULL);
        IF parent_item IS NULL OR NOT wants_stream THEN result:='continuation'; RETURN NEXT; RETURN; END IF;
    END IF;
    IF policy=0 AND wire='responses' AND EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c
        WHERE c.offer_id=oid AND c.default_responses_write) THEN policy:=1; END IF;
    IF features IS NOT NULL AND (parent_policy&3)<>0 THEN policy:=((policy|parent_policy)&3)::smallint; END IF;
    IF (policy<>0 OR features IS NOT NULL)
        AND (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription' THEN
        result:=CASE WHEN features IS NULL THEN 'cache_unavailable' ELSE 'websocket_unavailable' END; RETURN NEXT; RETURN;
    END IF;
    terms:=relay_hosted.text_offer_terms(o);
    IF policy<>0 AND (NOT relay_hosted.text_cache_rates_cover(policy,(terms->>'short')::numeric,(terms->>'long')::numeric)
        OR NOT terms ?| ARRAY['short','long']) THEN
        result:='cache_unavailable'; RETURN NEXT; RETURN;
    END IF;
    stamp:=clock_timestamp();
    sized:=parent_bound+input_bytes*o.tokens_per_byte+o.overhead_tokens;
    IF sized>o.max_input_bytes*o.tokens_per_byte+o.overhead_tokens THEN
        result:='continuation'; RETURN NEXT; RETURN;
    END IF;
    IF parent_item IS NULL AND features IS NULL AND policy=0 THEN
        supply:=relay_hosted.prepare_text_supply(o,wants_stream);
    ELSE
        SELECT array_agg(p.id),bool_or(a.item IS NOT NULL) INTO selected,supply.has_account
        FROM relay_hosted.text_offer_supply(o) p
        LEFT JOIN relay_hosted.local_account_supply a ON a.item=p.id
        WHERE (parent_item IS NULL OR p.id=parent_item)
            AND (features IS NOT NULL OR NOT wants_stream OR relay_hosted.text_stream_available(p.id))
            AND (features IS NULL AND policy=0 OR relay_hosted.text_transport_purchase_bound(
                p,space,wants_stream,sized,output_cap,policy,features,stamp) IS NOT NULL);
        supply.snapshot:=relay_hosted.intern_text_supply(o.scope_id,selected);
    END IF;
    IF supply.snapshot IS NULL THEN result:=CASE WHEN parent_request IS NOT NULL THEN 'continuation'
        WHEN features IS NOT NULL THEN 'websocket_unavailable'
        WHEN policy<>0 THEN 'cache_unavailable' ELSE 'unoffered' END; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.closed_at IS NULL)>=20 THEN
        result:='capacity'; RETURN NEXT; RETURN; END IF;
    IF policy=0 AND features IS NULL AND wire='responses' AND terms ?| ARRAY['short','long'] AND supply.has_account THEN
        passive:=(terms?'short')::integer+2*(terms?'long')::integer;
    END IF;
    stamp:=clock_timestamp();
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN;
    END IF;
    held:=relay_hosted.text_terms_bound(terms,sized,output_cap,policy|passive);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_set_id,streaming,cache_policy,websocket_features,account_write_mask)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply.snapshot,wants_stream,policy,features,passive)
    RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;
