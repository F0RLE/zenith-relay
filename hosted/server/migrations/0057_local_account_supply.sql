-- Register the internal route before staging its key. Even an interrupted
-- qualification must never surface as an imported API connection.
CREATE TABLE relay_hosted.local_account_sources (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    source_id uuid PRIMARY KEY,
    model text NOT NULL,
    endpoint text NOT NULL
);

CREATE TABLE relay_hosted.local_account_supply (
    item uuid PRIMARY KEY REFERENCES relay_hosted.text_inventory(id),
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    source_id uuid NOT NULL REFERENCES relay_hosted.local_account_sources(source_id),
    ready_until timestamptz NOT NULL,
    initial_terms jsonb NOT NULL
);

ALTER FUNCTION relay_hosted.text_inventory_fenced(uuid) RENAME TO text_generation_fenced;

CREATE FUNCTION relay_hosted.register_local_account_source(origin text, tag bytea, supplier uuid,
    requested text, endpoint text, checked_item uuid, expected_access bigint) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; scope uuid;
BEGIN
    IF origin !~ '^https://localhost(:[0-9]+)?$' OR endpoint !~ '^http://127\.0\.0\.1:[0-9]+/v1$'
        OR octet_length(requested) NOT BETWEEN 1 AND 256 THEN RETURN false; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN false; END IF;
    SELECT h.id,c.qualification_scope_ref INTO iid,scope FROM relay_hosted.installations h JOIN relay_hosted.service_control c
        ON c.installation_id=h.id WHERE h.public_origin=origin AND c.mode='qualification';
    IF NOT FOUND THEN RETURN false; END IF;
    -- A second tab must not spend quota on a second live check. Retrying
    -- the original operation can only read its existing qualifier receipts.
    IF EXISTS(SELECT FROM relay_hosted.local_account_supply a
        JOIN relay_hosted.current_text_inventory i ON i.id=a.item AND i.scope_id=scope
        WHERE a.source_id=supplier AND a.item<>checked_item AND NOT relay_hosted.text_generation_fenced(i.id))
        OR (coalesce((SELECT revision FROM relay_hosted.text_pool_model_access
            WHERE installation_id=iid AND model=requested),0)<>expected_access AND NOT EXISTS(
            SELECT FROM relay_hosted.local_account_supply a WHERE a.item=checked_item AND a.source_id=supplier))
        THEN RETURN false; END IF;
    INSERT INTO relay_hosted.local_account_sources
        SELECT iid,supplier,requested,endpoint WHERE NOT EXISTS(
            SELECT FROM relay_hosted.connection_secret_slots s WHERE s.connection_id=supplier)
        ON CONFLICT DO NOTHING;
    RETURN EXISTS(SELECT FROM relay_hosted.local_account_sources a
        WHERE (a.installation_id,a.source_id,a.model,a.endpoint)=(iid,supplier,requested,$5));
END $$;

-- Filter before applying the page size and cursor, including for device reads.
CREATE OR REPLACE FUNCTION relay_hosted.connection_page(iid uuid, after_id uuid, inventory_view text) RETURNS jsonb
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    WITH page AS MATERIALIZED (
        SELECT s.connection_id,s.generation IS NOT NULL AS stored FROM relay_hosted.connection_secret_slots s
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,s.connection_id)
        WHERE s.installation_id=iid AND s.purpose='provider' AND (after_id IS NULL OR s.connection_id>after_id)
          AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.source_id=s.connection_id)
          AND v.action IS DISTINCT FROM 'remove'
          AND (inventory_view='all' OR (inventory_view='trash')=
            (s.generation IS NOT NULL AND v.action IS NOT DISTINCT FROM 'trash'))
          AND (inventory_view<>'proxies' OR s.generation IS NOT NULL AND EXISTS (
            SELECT FROM relay_hosted.connection_secret_slots p
            WHERE (p.installation_id,p.connection_id,p.purpose)=(iid,s.connection_id,'proxy')
              AND p.generation IS NOT NULL
          ))
        ORDER BY s.connection_id LIMIT 33
    ), visible AS (SELECT * FROM page ORDER BY connection_id LIMIT 32)
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'id',v.connection_id,'label',coalesce(c.plan->>'label',(SELECT i.source_label FROM relay_hosted.text_inventory i
            WHERE i.source_id=v.connection_id ORDER BY i.checked_at DESC,i.id DESC LIMIT 1)),
        'credential_state',CASE WHEN v.stored THEN 'stored' ELSE 'revoked' END,'proxy_bound',p.generation IS NOT NULL,
        'verified_models',ARRAY(SELECT DISTINCT i.model FROM relay_hosted.current_text_inventory i
            WHERE i.installation_id=iid AND i.source_id=v.connection_id ORDER BY i.model)
    ) ORDER BY v.connection_id),'[]'::jsonb),'next_after',CASE WHEN (SELECT count(*) FROM page)=33
        THEN (SELECT connection_id FROM visible ORDER BY connection_id DESC LIMIT 1) END)
    FROM visible v LEFT JOIN relay_hosted.connection_secret_slots p
        ON (p.installation_id,p.connection_id,p.purpose)=(iid,v.connection_id,'proxy')
    LEFT JOIN relay_hosted.desktop_source_copies c
        ON (c.installation_id,c.source_id)=(iid,v.connection_id) AND c.committed_at IS NOT NULL
$$;

-- Do not render the internal supplier as a second API connection. The owner
-- already has an account card. No classification by display label or URL.
CREATE FUNCTION relay_hosted.owner_catalog_rules(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE rules jsonb;
BEGIN
    rules:=relay_hosted.owner_text_rules(origin,tag);
    IF rules IS NULL OR origin !~ '^https://localhost(:[0-9]+)?$' THEN RETURN rules; END IF;
    RETURN (SELECT coalesce(jsonb_agg(CASE WHEN a.item IS NULL THEN r.value
        ELSE r.value||jsonb_build_object('account_supply',true) END ORDER BY r.n),'[]')
        FROM jsonb_array_elements(rules) WITH ORDINALITY r(value,n)
        LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=(r.value->>'source_id')::uuid
        LEFT JOIN relay_hosted.local_account_supply a ON a.item=(r.value->>'id')::uuid
        WHERE s.source_id IS NULL OR a.item IS NOT NULL AND ((r.value->>'enabled')::boolean OR
            EXISTS(SELECT FROM relay_hosted.current_text_inventory i WHERE i.id=a.item)));
END $$;

-- First publication is one owner decision. A replay must never reverse a
-- later pause or re-apply a superseded price.
CREATE FUNCTION relay_hosted.publish_initial_supplier(origin text, tag bytea, item_id uuid, op uuid,
    expected bigint, terms jsonb) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control;
    requested text; result text; access jsonb;
BEGIN
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h
        ON h.id=s.installation_id WHERE h.public_origin=origin;
    SELECT i.model INTO requested FROM relay_hosted.text_inventory i
        WHERE i.id=item_id AND i.scope_id=ctl.qualification_scope_ref;
    IF NOT FOUND OR ctl.mode<>'qualification' THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rule-operation:'||op::text,0));
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    IF EXISTS(SELECT FROM relay_hosted.text_rule_changes c WHERE c.operation=op) THEN
        RETURN relay_hosted.change_catalog_price(origin,tag,item_id,op,expected,'supplier_use',terms);
    END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_publication_revisions r
        WHERE (r.installation_id,r.model)=(ctl.installation_id,requested))
        OR EXISTS(SELECT FROM relay_hosted.text_pool_model_access a
        WHERE (a.installation_id,a.model)=(ctl.installation_id,requested))
        OR EXISTS(SELECT FROM relay_hosted.text_model_rules r
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled)
        THEN RETURN 'conflict'; END IF;
    result:=relay_hosted.change_catalog_price(origin,tag,item_id,op,expected,'supplier_use',terms);
    IF result<>'applied' THEN RETURN result; END IF;
    access:=relay_hosted.change_catalog_model_access(origin,tag,requested,0,true,NULL,NULL);
    IF access IS NULL OR access ? 'error' THEN
        RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=coalesce(access->>'error','denied');
    END IF;
    RETURN 'applied';
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;

-- A stopped workspace must not leave routes in the catalog for the inventory TTL.
CREATE FUNCTION relay_hosted.text_inventory_fenced(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_generation_fenced($1) OR EXISTS (
        SELECT FROM relay_hosted.local_account_supply a
        WHERE a.item=$1 AND a.ready_until<=statement_timestamp())
$$;

CREATE FUNCTION relay_hosted.refresh_local_account_supply(origin text, ready uuid[]) RETURNS void
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    UPDATE relay_hosted.local_account_supply a
    SET ready_until=CASE WHEN a.source_id=ANY(ready)
        THEN statement_timestamp()+interval '15 seconds' ELSE '-infinity'::timestamptz END
    FROM relay_hosted.installations h, relay_hosted.service_control c, relay_hosted.text_inventory i
    WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
        AND h.id=a.installation_id AND c.installation_id=h.id AND c.mode='qualification'
        AND i.id=a.item AND i.scope_id=c.qualification_scope_ref AND i.valid_until>statement_timestamp()
        AND (a.ready_until>statement_timestamp() OR a.source_id=ANY(ready))
$$;

-- An HTTP signature is not itself permission to spend account quota. Consume
-- exactly one still-open worker or qualifier claim, including across restarts.
CREATE TABLE relay_hosted.local_account_sends (
    attempt uuid PRIMARY KEY,
    expires_at timestamptz NOT NULL
);
CREATE INDEX local_account_sends_expiry ON relay_hosted.local_account_sends(expires_at);
CREATE FUNCTION relay_hosted.consume_local_account_send(origin text, supplier uuid, aid uuid) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE scope uuid; expiry timestamptz;
BEGIN
    SELECT c.qualification_scope_ref INTO scope FROM relay_hosted.installations h
        JOIN relay_hosted.service_control c ON c.installation_id=h.id
        JOIN relay_hosted.local_account_sources s ON s.installation_id=h.id
        WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
            AND c.mode='qualification' AND s.source_id=supplier;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT r.close_by INTO expiry FROM relay_hosted.text_requests r
        JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
        JOIN relay_hosted.local_account_supply a ON a.item=p.item
        JOIN relay_hosted.current_text_inventory i ON i.id=a.item AND i.scope_id=scope
        WHERE r.attempt_id=aid AND r.execution='dispatched' AND a.source_id=supplier
            AND NOT relay_hosted.text_inventory_fenced(i.id)
            AND relay_hosted.text_pool_model_enabled(scope,i.model);
    IF NOT FOUND THEN
        SELECT j.expires_at INTO expiry FROM relay_hosted.text_check_attempts j
            WHERE (j.id,j.source_id,j.scope_id)=(aid,supplier,scope) AND j.claimed
            AND NOT EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=aid)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_stream_checks s WHERE s.operation_id=aid);
    END IF;
    IF expiry IS NULL OR expiry<=clock_timestamp() THEN RETURN false; END IF;
    DELETE FROM relay_hosted.local_account_sends WHERE expires_at<=statement_timestamp();
    INSERT INTO relay_hosted.local_account_sends VALUES(aid,expiry) ON CONFLICT DO NOTHING;
    RETURN FOUND;
END $$;

-- Editing the account does not silently change a customer's contract. The
-- explicit price action reuses the admitted route, including notice periods.
CREATE FUNCTION relay_hosted.use_local_account_price(origin text, tag bytea, item_id uuid, supplier uuid,
    requested text, expected bigint, op uuid, terms jsonb) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE result text; iid uuid;
BEGIN
    SELECT h.id INTO iid FROM relay_hosted.installations h
        JOIN relay_hosted.service_control c ON c.installation_id=h.id
        JOIN relay_hosted.local_account_supply a ON a.installation_id=h.id
        JOIN relay_hosted.text_inventory i ON i.id=a.item AND i.scope_id=c.qualification_scope_ref
        WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
        AND (a.item,a.source_id,i.model)=(item_id,supplier,requested) AND a.ready_until>clock_timestamp()
        AND i.valid_until>clock_timestamp() AND relay_hosted.text_pool_model_enabled(i.scope_id,requested);
    IF iid IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775805 THEN RETURN 'inactive'; END IF;
    result:=relay_hosted.change_catalog_price(origin,tag,item_id,op,expected,'supplier_save',
        jsonb_build_object('percent',NULL,'overrides',terms));
    IF result<>'applied' THEN RETURN result; END IF;
    result:=relay_hosted.change_catalog_price(origin,tag,item_id,
        encode(substr(sha256(convert_to('local-account-sale:'||op::text,'UTF8')),1,16),'hex')::uuid,
        expected+1,'supplier_use',terms);
    IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=result; END IF;
    RETURN result;
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;

-- The owner confirms included (not metered) subscription capacity. Fixed
-- subscription expense remains in account economics. Never infer this for an
-- imported API key or substitute the sale price for its purchase price.
CREATE FUNCTION relay_hosted.activate_local_account_supply(origin text, tag bytea, item_id uuid,
    supplier uuid, requested text, endpoint text, terms jsonb, expected_access bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control; inv relay_hosted.text_inventory;
    existing relay_hosted.local_account_supply; outcome text; active boolean;
    included constant jsonb := '{"input":"0.000000000000","cached":"0.000000000000","output":"0.000000000000"}';
BEGIN
    IF origin !~ '^https://localhost(:[0-9]+)?$' OR endpoint !~ '^http://127\.0\.0\.1:[0-9]+/v1$'
        OR expected_access<0 THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h
        ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    SELECT * INTO inv FROM relay_hosted.text_inventory i
        WHERE (i.id,i.scope_id,i.source_id,i.model,i.base_url,i.wire_api,i.uses_proxy)
            =(item_id,ctl.qualification_scope_ref,supplier,requested,endpoint,'responses',false)
        AND i.source_label='Account '||left(supplier::text,8)
        AND EXISTS(SELECT FROM relay_hosted.local_account_sources a
            WHERE (a.installation_id,a.source_id,a.model,a.endpoint)=(ctl.installation_id,supplier,requested,$6))
        AND i.valid_until>clock_timestamp()
        AND EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=i.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w WHERE w.source_id=supplier);
    IF NOT FOUND THEN RETURN 'inactive'; END IF;
    SELECT * INTO existing FROM relay_hosted.local_account_supply a WHERE a.item=item_id;
    IF FOUND THEN
        RETURN CASE WHEN existing.initial_terms=terms THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF NOT relay_hosted.valid_text_price_overrides(terms,inv.max_input_bytes*inv.tokens_per_byte+inv.overhead_tokens,
        ARRAY['input','cached','output']) OR NOT terms ?& ARRAY['input','cached','output']
        THEN RETURN 'invalid'; END IF;
    IF coalesce((SELECT a.revision FROM relay_hosted.text_pool_model_access a
        WHERE (a.installation_id,a.model)=(ctl.installation_id,requested)),0)<>expected_access
        THEN RETURN 'conflict'; END IF;
    SELECT EXISTS(SELECT FROM relay_hosted.text_model_rules r
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled) INTO active;
    -- Adding a supplier never reopens a disabled model or changes an existing sale.
    IF expected_access<>0 AND NOT active
        THEN RETURN 'conflict'; END IF;
    INSERT INTO relay_hosted.local_account_supply VALUES
        (item_id,ctl.installation_id,supplier,clock_timestamp()+interval '15 seconds',terms);
    outcome:=relay_hosted.change_text_rule(origin,tag,item_id,gen_random_uuid(),0,'admit','{}',NULL,NULL,NULL,NULL,NULL,NULL);
    IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    outcome:=relay_hosted.change_catalog_price(origin,tag,item_id,gen_random_uuid(),1,'purchase_save',included);
    IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    outcome:=relay_hosted.change_catalog_price(origin,tag,item_id,gen_random_uuid(),2,'supplier_save',
        jsonb_build_object('percent',NULL,'overrides',terms));
    IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    IF NOT active THEN
        outcome:=relay_hosted.publish_initial_supplier(origin,tag,item_id,gen_random_uuid(),3,terms);
        IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    END IF;
    -- Check compatibility even when access is paused. Rechecking an expired
    -- account may restore capacity but must not undo the owner's pause.
    IF NOT EXISTS(SELECT FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        CROSS JOIN LATERAL relay_hosted.affordable_text_offer_supply(o) b
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled AND b.id=item_id)
        THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE='inactive'; END IF;
    RETURN 'applied';
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.text_inventory_fenced(uuid),
    relay_hosted.register_local_account_source(text,bytea,uuid,text,text,uuid,bigint),
    relay_hosted.consume_local_account_send(text,uuid,uuid),
    relay_hosted.owner_catalog_rules(text,bytea),
    relay_hosted.use_local_account_price(text,bytea,uuid,uuid,text,bigint,uuid,jsonb),
    relay_hosted.publish_initial_supplier(text,bytea,uuid,uuid,bigint,jsonb),
    relay_hosted.refresh_local_account_supply(text,uuid[]),
    relay_hosted.activate_local_account_supply(text,bytea,uuid,uuid,text,text,jsonb,bigint) FROM PUBLIC;
