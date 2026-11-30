-- Supply consent is independent of selling terms. Before a change is made,
-- the existing restricted text offers are API-only.
CREATE TABLE relay_hosted.text_supply_policies (
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions,
    model text COLLATE "C" NOT NULL,
    revision bigint NOT NULL CHECK (revision>0),
    primary_kind text NOT NULL CHECK (primary_kind IN ('api','subscription')),
    backup_sources uuid[] NOT NULL CHECK (cardinality(backup_sources)<=128
        AND array_position(backup_sources,NULL::uuid) IS NULL
        AND (primary_kind='subscription' OR cardinality(backup_sources)=0)),
    operation_id uuid NOT NULL UNIQUE,
    actor uuid NOT NULL REFERENCES relay_hosted.users,
    confirmed_by uuid NOT NULL REFERENCES relay_hosted.admin_credentials(passkey_id),
    changed_at timestamptz NOT NULL,
    PRIMARY KEY(scope_id,model,revision)
);
CREATE TRIGGER sealed_text_supply_policy BEFORE UPDATE OR DELETE ON relay_hosted.text_supply_policies
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- Exact offer qualification and confirmed quota observations belong to a
-- vetted connector. API intake and owner browser commands never write here.
CREATE TABLE relay_hosted.text_subscription_capacity (
    offer_id uuid NOT NULL REFERENCES relay_hosted.text_offers,
    member_id uuid NOT NULL,
    observation_id uuid NOT NULL UNIQUE,
    enabled boolean NOT NULL,
    stream_qualified boolean NOT NULL,
    qualified_until timestamptz NOT NULL CHECK (isfinite(qualified_until)),
    checked_at timestamptz,
    valid_until timestamptz,
    exhausted_until timestamptz,
    CHECK ((checked_at IS NULL AND valid_until IS NULL AND exhausted_until IS NULL) OR
        (isfinite(checked_at) AND isfinite(valid_until) AND isfinite(exhausted_until)
            AND checked_at IS NOT NULL AND valid_until IS NOT NULL AND exhausted_until IS NOT NULL
            AND checked_at<valid_until AND checked_at<exhausted_until AND valid_until<=checked_at+interval '5 minutes')),
    PRIMARY KEY(offer_id,member_id)
);
REVOKE ALL ON TABLE relay_hosted.text_supply_policies,relay_hosted.text_subscription_capacity FROM PUBLIC;

CREATE FUNCTION relay_hosted.text_supply_lock_key(scope_id uuid,model_id text)
RETURNS bigint LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT hashtextextended('text-supply:'||$1::text||':'||$2,0)
$$;

CREATE FUNCTION relay_hosted.lock_subscription_capacity()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers;
BEGIN
    IF TG_OP='UPDATE' AND (NEW.offer_id,NEW.member_id)<>(OLD.offer_id,OLD.member_id) THEN
        RAISE EXCEPTION 'Subscription binding is immutable';
    END IF;
    SELECT * INTO STRICT o FROM relay_hosted.text_offers
        WHERE id=CASE WHEN TG_OP='DELETE' THEN OLD.offer_id ELSE NEW.offer_id END;
    PERFORM pg_advisory_xact_lock(relay_hosted.text_supply_lock_key(o.scope_id,o.model));
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER fence_text_subscription_capacity BEFORE INSERT OR UPDATE OR DELETE ON relay_hosted.text_subscription_capacity
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.lock_subscription_capacity();

CREATE FUNCTION relay_hosted.current_text_supply_policy(scope_id uuid,model_id text)
RETURNS relay_hosted.text_supply_policies LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT p FROM relay_hosted.text_supply_policies p WHERE (p.scope_id,p.model)=($1,$2)
        ORDER BY p.revision DESC LIMIT 1
$$;

CREATE FUNCTION relay_hosted.text_offer_has_subscription(oid uuid,stamp timestamptz)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_subscription_capacity c
        WHERE c.offer_id=$1 AND c.enabled AND c.qualified_until>$2)
$$;

-- Losing the last qualification, including after a new tariff revision,
-- never leaves an offer listed as API-only. Transient capacity isn't a delisting.
CREATE OR REPLACE VIEW relay_hosted.active_text_listings AS
    SELECT h.public_origin,r.id AS item,o.*
    FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer AND o.inventory_id=r.id
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.mode='qualification'
    JOIN relay_hosted.installations h ON h.id=s.installation_id
    WHERE r.enabled AND r.admitted AND NOT relay_hosted.model_publication_due(h.id,o.model,false,clock_timestamp())
        AND EXISTS(SELECT FROM relay_hosted.text_offer_supply(o))
        AND CASE WHEN (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
            THEN relay_hosted.text_offer_has_subscription(o.id,statement_timestamp()) ELSE true END;

CREATE OR REPLACE FUNCTION relay_hosted.lock_text_authority(origin text,oid uuid,kid uuid,proof bytea)
RETURNS uuid LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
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
        AND r.admitted AND r.enabled FOR SHARE OF k,r;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(offer_scope,offer_model));
    IF until_at<=clock_timestamp() OR NOT EXISTS(SELECT FROM relay_hosted.text_offers o
        CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) p WHERE o.id=oid) THEN RETURN NULL; END IF;
    IF (relay_hosted.current_text_supply_policy(offer_scope,offer_model)).primary_kind='subscription'
        AND NOT relay_hosted.text_offer_has_subscription(oid,clock_timestamp()) THEN RETURN NULL; END IF;
    RETURN space;
END $$;

ALTER TABLE relay_hosted.text_requests ADD COLUMN supply_policy_revision bigint NOT NULL DEFAULT 0
    CHECK (supply_policy_revision>=0);
CREATE TRIGGER sealed_text_request_supply_policy BEFORE UPDATE OF supply_policy_revision ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE FUNCTION relay_hosted.pin_text_supply_policy()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers;
BEGIN
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=NEW.offer_id;
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(o.scope_id,o.model));
    NEW.supply_policy_revision:=coalesce((relay_hosted.current_text_supply_policy(o.scope_id,o.model)).revision,0);
    RETURN NEW;
END $$;
CREATE TRIGGER pin_text_request_supply_policy BEFORE INSERT ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.pin_text_supply_policy();

ALTER TABLE relay_hosted.text_purchase_attempts ADD COLUMN backup_policy_revision bigint CHECK (backup_policy_revision>0),
    ADD COLUMN backup_exhaustion jsonb,
    ADD CHECK ((backup_policy_revision IS NULL)=(backup_exhaustion IS NULL)),
    ADD CHECK (backup_exhaustion IS NULL OR
        (jsonb_typeof(backup_exhaustion)='array' AND jsonb_array_length(backup_exhaustion) BETWEEN 1 AND 128));

CREATE FUNCTION relay_hosted.text_subscription_exhaustion(oid uuid, wants_stream boolean, stamp timestamptz)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_agg(jsonb_build_object('member',c.member_id,'observation',c.observation_id,
        'checked_at',c.checked_at,'valid_until',least(c.valid_until,c.exhausted_until,c.qualified_until)) ORDER BY c.member_id)
    FROM (SELECT * FROM relay_hosted.text_subscription_capacity c
        WHERE c.offer_id=$1 AND c.enabled AND (NOT $2 OR c.stream_qualified)
        ORDER BY c.member_id LIMIT 129) c
    HAVING count(*) BETWEEN 1 AND 128 AND bool_and((
        c.checked_at<=$3 AND c.valid_until>$3 AND c.exhausted_until>$3 AND c.qualified_until>$3) IS TRUE)
$$;

CREATE FUNCTION relay_hosted.text_backup_budgeted(src uuid)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT coalesce((SELECT c.limit_micro_usd>0 FROM relay_hosted.text_purchase_limit_changes c
        WHERE c.source_id=$1 ORDER BY c.revision DESC LIMIT 1),false)
$$;

-- A candidate excluded here cannot enter rotation or claim a slot. Compare
-- component by component to the *held* price; the source lock later guards headroom.
CREATE FUNCTION relay_hosted.text_request_api_supply(r relay_hosted.text_requests,o relay_hosted.text_offers,stamp timestamptz)
RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources FROM (SELECT 1) singleton
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE coalesce(p.revision,0)=(r).supply_policy_revision
            AND CASE WHEN p.primary_kind='subscription' THEN cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s
    WHERE s.id=ANY(coalesce((r).supply_items,ARRAY[(o).inventory_id]))
        AND (NOT (r).streaming OR EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_dispatch_preceded(origin text, req relay_hosted.text_requests,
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
            AND EXISTS (SELECT FROM relay_hosted.text_request_api_supply(w,o,stamp) p
                WHERE p.source_id=src AND least(p.valid_until,p.scope_expires_at)>stamp
                    AND relay_hosted.text_source_state(src,p.model,
                        relay_hosted.text_cost_bound(w.input_bound,w.output_bound,p.input_rate,p.cached_rate,p.output_rate),stamp)='ready')
    )
$$;

CREATE OR REPLACE FUNCTION relay_hosted.claim_text_candidate(origin text,rid uuid,aid uuid,space uuid,kid uuid,src uuid,
    model text,auth_rev bigint,tariff_rev bigint,bound bigint,tag bytea,input_cap integer,output_cap integer,
    inventory uuid,purchase_rev bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE proof bytea; o relay_hosted.text_offers; req relay_hosted.text_requests; p relay_hosted.text_supply_binding;
    stamp timestamptz; key_expires timestamptz; purchase_bound bigint; state text; installation uuid;
    policy relay_hosted.text_supply_policies; exhaustion jsonb;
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
    stamp:=clock_timestamp();
    SELECT * INTO p FROM relay_hosted.text_request_api_supply(req,o,stamp) x
        WHERE x.id=inventory AND x.source_id=src AND x.rate_revision=purchase_rev;
    IF NOT FOUND OR req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp) THEN RETURN 'denied'; END IF;
    purchase_bound:=relay_hosted.text_cost_bound(req.input_bound,req.output_bound,p.input_rate,p.cached_rate,p.output_rate);
    state:=relay_hosted.text_source_state(src,p.model,purchase_bound,stamp);
    IF state='busy' THEN RETURN 'busy'; END IF;
    IF state IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    IF relay_hosted.text_workspace_dispatch_full(space)
        OR relay_hosted.text_dispatch_preceded(origin,req,src,installation,stamp) THEN RETURN 'busy'; END IF;
    stamp:=clock_timestamp();
    IF req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp)
        OR relay_hosted.text_source_state(src,p.model,purchase_bound,stamp) IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    policy:=relay_hosted.current_text_supply_policy(o.scope_id,o.model);
    IF policy.primary_kind='subscription' THEN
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
            FROM relay_hosted.text_request_api_supply(r,o,statement_timestamp()) b
        ) i
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cost_bound(r.input_bound,r.output_bound,i.input_rate,i.cached_rate,i.output_rate) cost) v
        CROSS JOIN LATERAL (SELECT relay_hosted.text_source_state(i.source_id,i.model,v.cost,clock_timestamp()) state) a
        WHERE a.state<>'blocked'
    ),'[]'::jsonb))
    FROM waiting r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_pool_rotation_changes p ON (p.operation_id,p.scope_id)=(r.rotation_operation_id,o.scope_id)
$$;

REVOKE ALL ON FUNCTION relay_hosted.text_supply_lock_key(uuid,text),relay_hosted.lock_subscription_capacity(),
    relay_hosted.current_text_supply_policy(uuid,text),relay_hosted.pin_text_supply_policy(),
    relay_hosted.text_offer_has_subscription(uuid,timestamptz),
    relay_hosted.text_subscription_exhaustion(uuid,boolean,timestamptz),relay_hosted.text_backup_budgeted(uuid),
    relay_hosted.text_request_api_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz) FROM PUBLIC;
