-- A quote belongs to a checked connection, not to its admission. Never let a
-- second check overwrite an admitted supplier's (source, model, wire) quote.
CREATE FUNCTION relay_hosted.parked_price_target(i relay_hosted.text_inventory) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.current_text_inventory c WHERE c.id=i.id)
        AND NOT relay_hosted.text_inventory_fenced(i.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.source_id=i.source_id)
        AND NOT EXISTS(
            SELECT FROM relay_hosted.text_inventory x JOIN relay_hosted.text_model_rules r ON r.id=x.id
            WHERE (x.scope_id,x.source_id,x.model,x.wire_api,x.inventory_epoch)
                =(i.scope_id,i.source_id,i.model,i.wire_api,i.inventory_epoch)
              AND x.id<>i.id AND (r.admitted OR (x.checked_at,x.id)>(i.checked_at,i.id)))
$$;
REVOKE ALL ON FUNCTION relay_hosted.parked_price_target(relay_hosted.text_inventory) FROM PUBLIC;

-- Return the same price editor data before admission. The existing supply
-- view still requires admission, so a parked quote is never available to sell.
CREATE OR REPLACE FUNCTION relay_hosted.owner_catalog_rules(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE rules jsonb;
BEGIN
    rules:=relay_hosted.owner_text_rules(origin,tag);
    IF rules IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(CASE
        WHEN a.item IS NOT NULL THEN r.value||jsonb_build_object('account_supply',true)
        WHEN NOT m.admitted AND relay_hosted.parked_price_target(i)
            THEN r.value||jsonb_build_object('supplier_price',relay_hosted.text_supplier_price_view(c.installation_id,i,p))
        ELSE r.value END ORDER BY r.n),'[]')
        FROM jsonb_array_elements(rules) WITH ORDINALITY r(value,n)
        JOIN relay_hosted.text_inventory i ON i.id=(r.value->>'id')::uuid
        JOIN relay_hosted.service_control c ON c.qualification_scope_ref=i.scope_id
        JOIN relay_hosted.text_model_rules m ON m.id=i.id
        LEFT JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(i.id,m.purchase_revision)
        LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=i.source_id
        LEFT JOIN relay_hosted.local_account_supply a ON a.item=i.id
        WHERE s.source_id IS NULL OR a.item IS NOT NULL AND (m.enabled OR
            EXISTS(SELECT FROM relay_hosted.current_text_inventory v WHERE v.id=a.item)));
END $$;

-- Keep the owner session, operation, inventory and publication locks for
-- edits made in Connections. A source default alone is not a retail draft.
CREATE OR REPLACE FUNCTION relay_hosted.change_catalog_price(origin text, tag bytea, item uuid, op uuid,
    expected bigint, action text, data jsonb) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control; requested text;
    result text; replay boolean;
BEGIN
    IF action NOT IN ('save','review','supplier_save','supplier_use','purchase_save') THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin;
    SELECT i.model INTO requested FROM relay_hosted.text_inventory i WHERE i.id=item;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    IF ctl.mode<>'qualification' OR NOT EXISTS(SELECT FROM relay_hosted.text_inventory i
        WHERE i.id=item AND i.scope_id=ctl.qualification_scope_ref) THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rule-operation:'||op::text,0));
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    IF sess.expires_at<=clock_timestamp() OR sess.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    IF action IN ('supplier_save','supplier_use','purchase_save')
        OR (action='save' AND jsonb_typeof(data)='object' AND data?'source_markup'
            AND data-'source_markup'='{}'::jsonb AND EXISTS(
                SELECT FROM relay_hosted.text_model_rules r WHERE r.id=item AND NOT r.admitted)) THEN
        RETURN relay_hosted.change_text_supplier_price(origin,tag,ctl,sess.user_id,item,op,expected,action,data);
    END IF;
    replay:=EXISTS(SELECT FROM relay_hosted.text_rule_changes c WHERE c.operation=op);
    result:=relay_hosted.change_text_rule(origin,tag,item,op,expected,action,data,NULL,NULL,NULL,NULL,NULL,NULL);
    IF result='applied' AND NOT replay AND (action='review' OR data ?| ARRAY['sale','input'])
        AND relay_hosted.text_pool_model_enabled(ctl.qualification_scope_ref,requested) THEN
        result:=relay_hosted.apply_catalog_model_price(origin,tag,ctl,requested,NULL,NULL,false);
        IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=result; END IF;
    END IF;
    RETURN result;
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_text_supplier_price(origin text, tag bytea, ctl relay_hosted.service_control,
    actor uuid, target_item uuid, op uuid, expected bigint, action text, data jsonb)
    RETURNS text LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE i relay_hosted.text_inventory; rule relay_hosted.text_model_rules; prior relay_hosted.text_rule_changes;
    live relay_hosted.text_inventory; review_revision bigint; markup jsonb;
    result text; rate relay_hosted.text_purchase_rates; rates jsonb; overrides jsonb; pct numeric;
    ceiling integer; allowed text[]:=ARRAY['input','cached','output'];
BEGIN
    IF action NOT IN ('supplier_save','supplier_use','purchase_save','save') OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR jsonb_typeof(data) IS DISTINCT FROM 'object' THEN RETURN 'invalid'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rule-operation:'||op::text,0));
    SELECT * INTO prior FROM relay_hosted.text_rule_changes r WHERE r.operation=op;
    IF FOUND THEN RETURN CASE WHEN (prior.item,prior.expected,prior.actor,prior.action,prior.payload)
        =(target_item,expected,actor,action,data) THEN 'applied' ELSE 'conflict' END; END IF;
    SELECT * INTO STRICT i FROM relay_hosted.text_inventory x WHERE x.id=target_item;
    IF action='supplier_use' THEN
        PERFORM FROM relay_hosted.text_model_rules r WHERE (r.scope_id,r.model)=(i.scope_id,i.model)
            AND r.enabled FOR NO KEY UPDATE;
    END IF;
    SELECT * INTO STRICT rule FROM relay_hosted.text_model_rules x WHERE x.id=target_item FOR NO KEY UPDATE;
    IF rule.revision<>expected THEN RETURN 'conflict'; END IF;
    IF rule.admitted THEN
        IF NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,action='supplier_use') b WHERE b.id=target_item)
            THEN RETURN 'conflict'; END IF;
    ELSIF action='supplier_use' OR NOT relay_hosted.parked_price_target(i) THEN
        RETURN 'conflict';
    END IF;
    ceiling:=CASE WHEN i.wire_api IN ('messages','responses') THEN
        i.max_input_bytes*i.tokens_per_byte+i.overhead_tokens ELSE 0 END;
    IF i.wire_api IN ('messages','responses') THEN allowed:=allowed||ARRAY['short','long']; END IF;
    SELECT * INTO rate FROM relay_hosted.text_purchase_rates r WHERE (r.item,r.revision)=(target_item,rule.purchase_revision);
    IF action='save' THEN
        markup:=data->'source_markup';
        IF data-'source_markup'<>'{}'::jsonb OR jsonb_typeof(markup) IS DISTINCT FROM 'object'
            OR NOT (markup ?& ARRAY['expected_revision','percent']) OR markup-ARRAY['expected_revision','percent']<>'{}'::jsonb
            OR jsonb_typeof(markup->'expected_revision')<>'string'
            OR markup->>'expected_revision' !~ '^(0|[1-9][0-9]{0,18})$'
            OR (markup->>'expected_revision')::numeric>=9223372036854775807
            OR (markup->'percent'<>'null'::jsonb AND (jsonb_typeof(markup->'percent')<>'string'
                OR markup->>'percent' !~ '^(0|[1-9][0-9]{0,11})\.[0-9]{12}$')) THEN RETURN 'invalid'; END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('text-markup:'||i.source_id::text,0));
        SELECT coalesce(max(m.revision),0) INTO review_revision FROM relay_hosted.latest_text_source_markup m
            WHERE m.source_id=i.source_id;
        IF review_revision<>(markup->>'expected_revision')::bigint THEN RETURN 'conflict'; END IF;
    ELSIF action='purchase_save' THEN
        IF NOT relay_hosted.valid_text_price_overrides(data,ceiling,allowed)
            OR NOT (data ?& ARRAY['input','output','cached'])
            OR EXISTS(SELECT FROM jsonb_array_elements(data->'bands') b
                WHERE ((b->'rates' ? 'short') AND NOT data?'short') OR ((b->'rates' ? 'long') AND NOT data?'long'))
            THEN RETURN 'invalid'; END IF;
        review_revision:=coalesce(rate.revision,0)+1;
        INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate,context_bands)
            VALUES(target_item,review_revision,(data->>'input')::numeric,(data->>'cached')::numeric,(data->>'output')::numeric,
                coalesce(data->'bands','[]'));
        INSERT INTO relay_hosted.text_cache_purchase_rates(item,revision,short_rate,long_rate)
            SELECT target_item,review_revision,(data->>'short')::numeric,(data->>'long')::numeric
            WHERE data ?| ARRAY['short','long'];
        UPDATE relay_hosted.text_model_rules r SET purchase_revision=review_revision,revision=r.revision+1 WHERE r.id=target_item;
    ELSIF rate.revision IS NULL THEN
        RETURN 'purchase_required';
    ELSIF action='supplier_save' THEN
        IF data-ARRAY['percent','overrides']<>'{}'::jsonb OR NOT (data ?& ARRAY['percent','overrides'])
            OR jsonb_typeof(data->'overrides') IS DISTINCT FROM 'object'
            OR (data->'percent'<>'null'::jsonb AND (jsonb_typeof(data->'percent')<>'string'
                OR data->>'percent' !~ '^[1-9][0-9]{2,11}\.[0-9]{12}$')) THEN RETURN 'invalid'; END IF;
        overrides:=data->'overrides';
        IF NOT relay_hosted.valid_text_price_overrides(overrides,ceiling,allowed) THEN RETURN 'invalid'; END IF;
        pct:=(data->>'percent')::numeric;
        rates:=relay_hosted.text_supplier_rates(rate,coalesce(pct,(SELECT m.percent+100
            FROM relay_hosted.latest_text_source_markup m WHERE m.source_id=i.source_id),100),overrides);
        IF rates IS NULL THEN RETURN 'below_cost'; END IF;
        INSERT INTO relay_hosted.text_supplier_prices(installation_id,source_id,model,wire,percent,overrides)
            VALUES(ctl.installation_id,i.source_id,i.model,i.wire_api,pct,overrides)
            ON CONFLICT (installation_id,source_id,model,wire) DO UPDATE
            SET percent=excluded.percent,overrides=excluded.overrides;
    ELSE
        IF NOT relay_hosted.valid_text_price_overrides(data,ceiling,allowed)
            OR NOT (data ?& ARRAY['input','output','cached']) THEN RETURN 'invalid'; END IF;
        rates:=relay_hosted.text_supplier_price_view(ctl.installation_id,i,rate)->'terms';
        IF rates IS NULL OR rates='null' THEN RETURN 'below_cost'; END IF;
        IF rates<>data THEN RETURN 'review_stale'; END IF;
        SELECT a.* INTO live FROM relay_hosted.text_model_rules r
            JOIN relay_hosted.text_inventory a ON a.id=r.id
            WHERE (r.scope_id,r.model)=(i.scope_id,i.model) AND r.enabled;
        IF NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(CASE WHEN live.id IS NULL THEN i ELSE live END,true) b
            WHERE b.id=i.id AND relay_hosted.text_supplier_binding_ready(b))
            THEN RETURN 'inactive'; END IF;
        INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload)
            VALUES(op,target_item,actor,expected,action,data);
        SELECT coalesce(max(r.revision),0)+1 INTO review_revision FROM relay_hosted.text_sale_reviews r
            WHERE (r.scope_id,r.model)=(i.scope_id,i.model);
        INSERT INTO relay_hosted.text_sale_reviews(scope_id,model,revision,mode,rates,operation)
            VALUES(i.scope_id,i.model,review_revision,'fixed',relay_hosted.text_base_prices(rates),op);
        INSERT INTO relay_hosted.text_supplier_choices(scope_id,model,review_revision,item,terms)
            VALUES(i.scope_id,i.model,review_revision,i.id,rates);
        UPDATE relay_hosted.text_model_rules r SET revision=r.revision+1
            WHERE (r.scope_id,r.model)=(i.scope_id,i.model);
        IF live.id IS NOT NULL AND relay_hosted.text_pool_model_enabled(ctl.qualification_scope_ref,i.model) THEN
            result:=relay_hosted.apply_catalog_model_price(origin,tag,ctl,i.model,NULL,NULL,false);
            IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=result; END IF;
        END IF;
        RETURN 'applied';
    END IF;
    INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload)
        VALUES(op,target_item,actor,expected,action,data);
    IF markup IS NOT NULL THEN
        INSERT INTO relay_hosted.text_source_markups(source_id,revision,percent,operation)
            VALUES(i.source_id,review_revision+1,(markup->>'percent')::numeric,op);
    END IF;
    IF action<>'purchase_save' THEN
        UPDATE relay_hosted.text_model_rules r SET revision=r.revision+1 WHERE r.id=target_item;
    END IF;
    RETURN 'applied';
END $$;
