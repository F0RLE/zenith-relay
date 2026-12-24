-- The subscription includes the local supplier's capacity. A quoted write
-- window is a selling term, not evidence for an upstream cache check. Keep
-- purchase receipts immutable, including those from before this migration.
CREATE OR REPLACE FUNCTION relay_hosted.text_supplier_rates(p relay_hosted.text_purchase_rates, percent numeric, overrides jsonb)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH cost AS MATERIALIZED (
        SELECT CASE WHEN overrides ?| ARRAY['short','long'] AND EXISTS (
            SELECT FROM relay_hosted.local_account_supply a WHERE a.item=(p).item
        ) THEN jsonb_strip_nulls(jsonb_build_object(
            'short', CASE WHEN overrides?'short' THEN '0' END,
            'long', CASE WHEN overrides?'long' THEN '0' END))
        ELSE '{}'::jsonb END || relay_hosted.text_purchase_terms(p) AS terms
    ), rows AS (
        SELECT n,relay_hosted.text_marked_rates(relay_hosted.text_price_at(cost.terms,n::bigint+1),percent,
            relay_hosted.text_price_at(overrides,n::bigint+1)) AS rates
        FROM cost CROSS JOIN LATERAL relay_hosted.text_price_edges(cost.terms,overrides) n
    ), base AS (SELECT rates FROM rows WHERE n=0)
    SELECT CASE WHEN (SELECT count(*) FROM rows)<=9 AND NOT EXISTS(SELECT FROM rows WHERE rates IS NULL) THEN base.rates||
        coalesce((SELECT jsonb_build_object('bands',jsonb_agg(jsonb_build_object('after',n,'rates',rows.rates) ORDER BY n))
            FROM rows WHERE n>0 HAVING count(*)>0),'{}') END FROM base
$$;

CREATE OR REPLACE FUNCTION relay_hosted.activate_local_account_supply(origin text, tag bytea, item_id uuid,
    supplier uuid, requested text, endpoint text, terms jsonb, expected_access bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control;
    existing relay_hosted.local_account_supply; outcome text; active boolean;
    expiry timestamptz; stamp timestamptz; epoch bigint;
    included constant jsonb := '{"input":"0.000000000000","cached":"0.000000000000","output":"0.000000000000"}';
    input_limit constant integer := 1048576;
    overhead constant integer := 4096;
BEGIN
    IF origin !~ '^https://localhost(:[0-9]+)?$' OR endpoint !~ '^http://127\.0\.0\.1:[0-9]+/v1$'
        OR requested COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        OR expected_access<0 OR item_id='00000000-0000-0000-0000-000000000000' THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h
        ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('local-inventory:'||ctl.qualification_scope_ref::text,0));
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    SELECT q.expires_at,coalesce(v.inventory_epoch,0) INTO expiry,epoch
        FROM relay_hosted.local_account_sources a
        JOIN relay_hosted.static_source_provisions p ON (p.installation_id,p.source_id)=(a.installation_id,a.source_id)
        JOIN relay_hosted.configuration_revisions q ON q.id=ctl.qualification_scope_ref
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(a.installation_id,a.source_id)
        WHERE (a.installation_id,a.source_id,a.model,a.endpoint)=(ctl.installation_id,supplier,requested,$6)
            AND NOT p.proxied AND NOT coalesce(v.paused,false)
            AND relay_hosted.text_source_matches(a.installation_id,a.source_id,1,0,false)
            AND NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w WHERE w.source_id=supplier)
            AND NOT EXISTS(SELECT FROM relay_hosted.desktop_source_copies d WHERE d.source_id=supplier);
    IF NOT FOUND OR expiry<=clock_timestamp() THEN RETURN 'inactive'; END IF;

    SELECT a.* INTO existing FROM relay_hosted.local_account_supply a
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE a.item=item_id AND a.source_id=supplier AND i.scope_id=ctl.qualification_scope_ref;
    IF FOUND THEN
        RETURN CASE WHEN existing.initial_terms=terms THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF relay_hosted.valid_text_price_overrides(terms,input_limit+overhead,ARRAY['input','cached','output','short','long'])
        IS NOT TRUE OR NOT terms ?& ARRAY['input','cached','output'] THEN RETURN 'invalid_price'; END IF;
    IF EXISTS(SELECT FROM jsonb_array_elements(terms->'bands') b
        WHERE (b->'rates'?'short' AND NOT terms?'short') OR (b->'rates'?'long' AND NOT terms?'long'))
        THEN RETURN 'invalid_price'; END IF;
    IF coalesce((SELECT a.revision FROM relay_hosted.text_pool_model_access a
        WHERE (a.installation_id,a.model)=(ctl.installation_id,requested)),0)<>expected_access
        OR EXISTS(SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item_id)
        OR EXISTS(SELECT FROM relay_hosted.local_account_supply a
            JOIN relay_hosted.current_text_inventory i ON i.id=a.item AND i.scope_id=ctl.qualification_scope_ref
            WHERE a.source_id=supplier AND NOT relay_hosted.text_generation_fenced(i.id))
        THEN RETURN 'conflict'; END IF;
    SELECT EXISTS(SELECT FROM relay_hosted.text_model_rules r
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled) INTO active;
    IF expected_access<>0 AND NOT active THEN RETURN 'conflict'; END IF;

    stamp:=clock_timestamp();
    IF expiry<=stamp THEN RETURN 'inactive'; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_inventory i WHERE i.scope_id=ctl.qualification_scope_ref
        AND (isfinite(expiry) OR i.valid_until>stamp))>=128 THEN RETURN 'capacity'; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,
        base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,
        close_after_s,checked_at,valid_until,inventory_epoch,wire_api,local_source)
        VALUES(item_id,ctl.qualification_scope_ref,supplier,1,0,false,endpoint,requested,
            'Account '||left(supplier::text,8),input_limit,16384,1,overhead,65,stamp,expiry,epoch,'responses',supplier)
        ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item_id,ctl.qualification_scope_ref,requested);
    INSERT INTO relay_hosted.local_account_supply VALUES
        (item_id,ctl.installation_id,supplier,stamp+interval '15 seconds',terms);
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
    IF NOT EXISTS(SELECT FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        CROSS JOIN LATERAL relay_hosted.affordable_text_offer_supply(o) b
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled AND b.id=item_id)
        THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE='inactive'; END IF;
    RETURN 'applied';
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;

-- A paused listing no longer has an effective rule. Keep its original
-- protocol and full tariff together rather than mixing in today's catalog.
CREATE OR REPLACE FUNCTION relay_hosted.owner_model_publications(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=origin;
    RETURN jsonb_build_object(
        'earliest_effective_at_s',floor(extract(epoch FROM statement_timestamp()))::bigint+86401,
        'items',coalesce((
        WITH models AS (
            SELECT r.model FROM relay_hosted.text_model_rules r
                WHERE r.scope_id=ctl.qualification_scope_ref AND (r.enabled OR r.admitted)
            UNION
            SELECT p.model FROM relay_hosted.text_publication_plans p WHERE p.installation_id=ctl.installation_id AND p.resolution IS NULL
        ), audience AS (
            SELECT w.id FROM relay_hosted.qualification_subjects q
            JOIN relay_hosted.configuration_revisions c ON c.id=q.scope_id
            JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
            JOIN relay_hosted.users u ON u.id=w.owner_user_id
            JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(c.provider_id,q.subject_digest,u.id)
            WHERE q.scope_id=ctl.qualification_scope_ref AND c.expires_at>statement_timestamp()
                AND u.disabled_at IS NULL AND e.revoked_at IS NULL
        ), impact AS (
            SELECT (SELECT count(*) FROM audience) AS workspaces,
                (SELECT count(*) FROM relay_hosted.customer_keys k JOIN audience a ON k.workspace_id=a.id
                    WHERE k.scope_id=ctl.qualification_scope_ref
                        AND relay_hosted.qualified_key_workspace(origin,k.id,k.verifier)=a.id) AS keys
        )
        SELECT jsonb_agg(jsonb_build_object('model',m.model,'revision',head.revision::text,'enabled',head.enabled,
            'scope_id',CASE WHEN ctl.mode='qualification' AND c.expires_at>statement_timestamp()
                THEN c.id END,
            'rates',relay_hosted.text_rates(o),'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens,
            'protocol',inv.wire_api,'terms',relay_hosted.text_offer_terms(o),
            'impact',jsonb_build_object('workspaces',i.workspaces,'keys',i.keys,'reserved',r.unclaimed,'holds',r.holds),
            'pending',CASE WHEN p.id IS NOT NULL THEN jsonb_build_object(
                'id',p.id,'action',CASE WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,'rates',p.rates,'reason',p.reason,
                'terms',coalesce(p.terms,relay_hosted.text_offer_terms(o)||p.rates),
                'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint,
                'announced_at_s',floor(extract(epoch FROM p.announced_at))::bigint,'recipients',cardinality(p.audience),
                'due',p.effective_at<=statement_timestamp()) END) ORDER BY m.model)
        FROM models m CROSS JOIN impact i
        CROSS JOIN LATERAL (SELECT * FROM relay_hosted.text_publication_revisions x
            WHERE (x.installation_id,x.model)=(ctl.installation_id,m.model) ORDER BY x.revision DESC LIMIT 1) head
        JOIN relay_hosted.text_offers o ON o.id=head.terms_offer_id
        JOIN relay_hosted.text_inventory inv ON inv.id=o.inventory_id
        LEFT JOIN relay_hosted.configuration_revisions c ON c.id=ctl.qualification_scope_ref
        LEFT JOIN relay_hosted.text_publication_plans p
            ON (p.installation_id,p.model)=(ctl.installation_id,m.model) AND p.resolution IS NULL
        CROSS JOIN LATERAL (SELECT count(*) FILTER (WHERE x.execution='reserved') AS unclaimed,count(*) AS holds
            FROM relay_hosted.text_requests x JOIN relay_hosted.text_offers t ON t.id=x.offer_id
            WHERE x.closed_at IS NULL AND (t.scope_id,t.model)=(ctl.qualification_scope_ref,m.model)) r
    ),'[]'::jsonb));
END $$;
