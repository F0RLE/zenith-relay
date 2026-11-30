-- Cache terms are opt-in extensions to a published offer and a checked
-- physical supplier revision. Nothing is backfilled from model names/prices.
CREATE TABLE relay_hosted.text_cache_sale_rates (
    offer_id uuid PRIMARY KEY REFERENCES relay_hosted.text_offers,
    short_rate numeric(30,12) CHECK (short_rate>=0 AND short_rate<1e12),
    long_rate numeric(30,12) CHECK (long_rate>=0 AND long_rate<1e12),
    default_responses_write boolean NOT NULL DEFAULT false,
    CHECK (short_rate IS NOT NULL OR long_rate IS NOT NULL),
    CHECK (NOT default_responses_write OR short_rate IS NOT NULL)
);
CREATE TABLE relay_hosted.text_cache_purchase_rates (
    item uuid NOT NULL,
    revision bigint NOT NULL,
    short_rate numeric(30,12) CHECK (short_rate>=0 AND short_rate<1e12),
    long_rate numeric(30,12) CHECK (long_rate>=0 AND long_rate<1e12),
    PRIMARY KEY(item,revision),
    FOREIGN KEY(item,revision) REFERENCES relay_hosted.text_purchase_rates,
    CHECK (short_rate IS NOT NULL OR long_rate IS NOT NULL)
);
CREATE TABLE relay_hosted.text_cache_checks (
    item uuid NOT NULL,
    revision bigint NOT NULL,
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces,
    streaming boolean NOT NULL,
    checked_at timestamptz NOT NULL,
    valid_until timestamptz NOT NULL,
    lifetimes smallint NOT NULL CHECK (lifetimes BETWEEN 1 AND 3),
    explicit_without_breakpoints boolean NOT NULL DEFAULT false,
    PRIMARY KEY(item,revision,workspace_id,streaming,checked_at),
    FOREIGN KEY(item,revision) REFERENCES relay_hosted.text_cache_purchase_rates,
    CHECK (valid_until>checked_at AND valid_until<=checked_at+interval '24 hours')
);
CREATE TRIGGER sealed_cache_sale BEFORE UPDATE OR DELETE ON relay_hosted.text_cache_sale_rates
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER sealed_cache_purchase BEFORE UPDATE OR DELETE ON relay_hosted.text_cache_purchase_rates
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER sealed_cache_check BEFORE UPDATE OR DELETE ON relay_hosted.text_cache_checks
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- Attaching a rate to a live offer would change its terms at the old revision.
CREATE FUNCTION relay_hosted.check_text_cache_sale_offer()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers; active uuid; wire text;
BEGIN
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=NEW.offer_id;
    SELECT r.last_offer INTO STRICT active FROM relay_hosted.text_model_rules r WHERE r.id=o.inventory_id FOR UPDATE;
    SELECT i.wire_api INTO STRICT wire FROM relay_hosted.text_inventory i WHERE i.id=o.inventory_id;
    IF wire NOT IN ('responses','messages') OR (NEW.default_responses_write AND wire<>'responses')
        OR EXISTS(SELECT FROM relay_hosted.text_offers a WHERE a.id=active AND a.revision>=o.revision)
        OR EXISTS(SELECT FROM relay_hosted.text_requests r WHERE r.offer_id=o.id) THEN
        RAISE EXCEPTION USING ERRCODE='23514',MESSAGE='cache terms require a new native text offer revision';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER cache_sale_terms_before_publication BEFORE INSERT ON relay_hosted.text_cache_sale_rates
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.check_text_cache_sale_offer();

ALTER TABLE relay_hosted.text_requests ADD COLUMN cache_policy smallint NOT NULL DEFAULT 0
    CHECK (cache_policy BETWEEN 0 AND 4);
CREATE TRIGGER sealed_text_cache_policy BEFORE UPDATE OF cache_policy ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE FUNCTION relay_hosted.text_cache_rates_cover(policy smallint,short_rate numeric,long_rate numeric)
RETURNS boolean LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT ($1&1=0 OR $2 IS NOT NULL) AND ($1&2=0 OR $3 IS NOT NULL)
$$;

-- NULL means that this dispatch is not qualified. The returned cost bounds
-- any partition of input across reads, writes and ordinary tokens.
CREATE FUNCTION relay_hosted.text_cache_purchase_bound(p relay_hosted.text_supply_binding,space uuid,
    streaming boolean,sized integer,output_cap integer,policy smallint,stamp timestamptz)
RETURNS bigint LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN $6=0 THEN
        relay_hosted.text_cost_bound($4,$5,(p).input_rate,(p).cached_rate,(p).output_rate)
    ELSE (SELECT relay_hosted.text_cost_bound($4,$5,greatest((p).input_rate,
        CASE WHEN $6&1<>0 THEN c.short_rate END,CASE WHEN $6&2<>0 THEN c.long_rate END),
        (p).cached_rate,(p).output_rate)
        FROM relay_hosted.text_cache_purchase_rates c
        JOIN LATERAL (
            SELECT e.valid_until,e.lifetimes,e.explicit_without_breakpoints FROM relay_hosted.text_cache_checks e
            WHERE (e.item,e.revision,e.workspace_id,e.streaming)=(c.item,c.revision,$2,$3)
                AND e.checked_at<=$7 ORDER BY e.checked_at DESC LIMIT 1
        ) e ON e.valid_until>$7 AND (CASE WHEN $6=4 THEN e.explicit_without_breakpoints
            ELSE (e.lifetimes&$6)=$6 END)
        WHERE (c.item,c.revision)=((p).id,(p).rate_revision)
            AND relay_hosted.text_cache_rates_cover($6,c.short_rate,c.long_rate))
    END
$$;

CREATE FUNCTION relay_hosted.reserve_text(origin text,oid uuid,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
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
        OR wants_stream IS NULL OR input_bytes NOT BETWEEN 1 AND o.max_input_bytes OR output_cap NOT BETWEEN 1 AND o.max_output_tokens THEN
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
        OR (policy<>0 AND wire NOT IN ('responses','messages')) THEN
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
        -- The first qualified cache slice is API-only. It cannot sit behind
        -- subscription fallback rules that do not price writes.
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
        result:='unoffered'; RETURN NEXT; RETURN; END IF;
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

CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text,oid uuid,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,parent_request uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT * FROM relay_hosted.reserve_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,0::smallint)
$$;

CREATE FUNCTION relay_hosted.reserve_published_text(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,wire text,parent_request uuid,policy smallint)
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
        requested_model,input_bytes,output_cap,wants_stream,parent_request,policy) x;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_published_text(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,wire text,parent_request uuid)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint)
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,0::smallint)
$$;

REVOKE ALL ON FUNCTION relay_hosted.check_text_cache_sale_offer(),
    relay_hosted.text_cache_rates_cover(smallint,numeric,numeric),
    relay_hosted.text_cache_purchase_bound(relay_hosted.text_supply_binding,uuid,boolean,integer,integer,smallint,timestamptz),
    relay_hosted.reserve_text(text,uuid,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,uuid,smallint),
    relay_hosted.reserve_published_text(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,text,uuid,smallint) FROM PUBLIC;
