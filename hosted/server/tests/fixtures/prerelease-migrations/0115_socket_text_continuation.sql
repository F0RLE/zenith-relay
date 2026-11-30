CREATE FUNCTION relay_hosted.reserve_text(origin text,oid uuid,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,parent_request uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply uuid[]; installation uuid; parent_item uuid;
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
        OR wants_stream IS NULL OR input_bytes NOT BETWEEN 1 AND o.max_input_bytes OR output_cap NOT BETWEEN 1 AND o.max_output_tokens THEN
        result:=CASE WHEN parent_request IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN;
    END IF;
    IF relay_hosted.lock_text_authority(origin,oid,kid,proof) IS DISTINCT FROM space
        OR NOT EXISTS(SELECT FROM relay_hosted.text_model_rules t WHERE t.id=o.inventory_id AND t.last_offer=oid) THEN
        result:=CASE WHEN parent_request IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN;
    END IF;
    SELECT s.admission_epoch,s.installation_id INTO epoch,installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id;
    IF parent_request IS NOT NULL THEN
        SELECT p.item INTO parent_item FROM relay_hosted.text_requests x
        JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=x.attempt_id
        WHERE (x.id,x.workspace_id,x.key_id,x.authority_epoch)=(parent_request,space,kid,epoch)
            AND x.execution='completed' AND x.streaming;
        IF parent_item IS NULL OR NOT wants_stream THEN result:='continuation'; RETURN NEXT; RETURN; END IF;
    END IF;
    SELECT array_agg(p.id ORDER BY p.id) INTO supply FROM relay_hosted.text_offer_supply(o) p
        WHERE (parent_item IS NULL OR p.id=parent_item)
            AND (NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=p.id));
    IF supply IS NULL THEN result:=CASE WHEN parent_item IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.closed_at IS NULL)>=20 THEN
        result:='capacity'; RETURN NEXT; RETURN; END IF;
    sized:=input_bytes*o.tokens_per_byte+o.overhead_tokens;
    stamp:=clock_timestamp();
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN; END IF;
    held:=relay_hosted.text_cost_bound(sized,output_cap,o.input_rate,o.cached_rate,o.output_rate);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply,wants_stream) RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text,oid uuid,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT * FROM relay_hosted.reserve_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,NULL)
$$;

CREATE FUNCTION relay_hosted.reserve_published_text(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,wire text,parent_request uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE oid uuid; v bigint; workspace uuid;
BEGIN
    workspace:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF workspace IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=workspace FOR NO KEY UPDATE;
    SELECT l.id,l.revision INTO oid,v FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_model_rules r ON r.id=l.item AND r.last_offer=l.id AND r.enabled
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=wire
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=workspace
        WHERE l.model=requested_model AND l.public_origin=origin FOR SHARE OF r;
    RETURN QUERY SELECT x.*,oid,v FROM relay_hosted.reserve_text(origin,oid,kid,proof,op,body_tag,claim_tag,
        requested_model,input_bytes,output_cap,wants_stream,parent_request) x;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_published_text(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,wire text)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint)
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,NULL)
$$;

-- Connection state may be gone, but authenticated repeats still get the
-- original receipt ID. A lookup cannot reserve or resurrect a turn.
CREATE FUNCTION relay_hosted.key_socket_repeat(origin text,kid uuid,proof bytea,op bytea,body_tag bytea)
RETURNS TABLE(result text,rid uuid) LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT CASE WHEN r.input_tag<>body_tag OR NOT r.streaming THEN 'conflict'
        WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END,
        CASE WHEN r.input_tag=body_tag AND r.streaming THEN r.id END
    FROM relay_hosted.text_requests r
    WHERE (r.workspace_id,r.key_id,r.operation_tag)=(relay_hosted.qualified_key_workspace(origin,kid,proof),kid,op)
$$;

REVOKE ALL ON FUNCTION
    relay_hosted.reserve_text(text,uuid,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,uuid),
    relay_hosted.reserve_published_text(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,text,uuid),
    relay_hosted.key_socket_repeat(text,uuid,bytea,bytea,bytea) FROM PUBLIC;
