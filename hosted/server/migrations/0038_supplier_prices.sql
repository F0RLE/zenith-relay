CREATE TABLE relay_hosted.text_supplier_prices (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    source_id uuid NOT NULL,
    model text COLLATE "C" NOT NULL,
    wire text NOT NULL,
    percent numeric(30,12) CHECK (percent>=100 AND percent<1e12),
    overrides jsonb NOT NULL CHECK (jsonb_typeof(overrides)='object'),
    PRIMARY KEY (installation_id,source_id,model,wire)
);

CREATE TABLE relay_hosted.text_supplier_choices (
    scope_id uuid NOT NULL,
    model text COLLATE "C" NOT NULL,
    review_revision bigint NOT NULL,
    item uuid NOT NULL REFERENCES relay_hosted.text_inventory(id),
    terms jsonb NOT NULL,
    PRIMARY KEY (scope_id,model,review_revision),
    FOREIGN KEY (scope_id,model,review_revision) REFERENCES relay_hosted.text_sale_reviews(scope_id,model,revision)
);

ALTER TABLE relay_hosted.text_purchase_rates ADD COLUMN context_bands jsonb NOT NULL DEFAULT '[]';
ALTER TABLE relay_hosted.text_offers ADD COLUMN context_bands jsonb NOT NULL DEFAULT '[]';

-- A threshold is exclusive and uses the provider's inclusive, metered input
-- count. A partial band replaces components of the base, not the previous band.
CREATE FUNCTION relay_hosted.text_price_at(terms jsonb, inputs bigint) RETURNS jsonb
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT (terms-'bands')||coalesce((
        SELECT b->'rates' FROM jsonb_array_elements(terms->'bands') b
        WHERE (b->>'after')::integer<inputs ORDER BY (b->>'after')::integer DESC LIMIT 1
    ),'{}')
$$;

CREATE FUNCTION relay_hosted.text_price_edges(a jsonb,b jsonb) RETURNS SETOF integer
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT 0 UNION SELECT (row->>'after')::integer FROM jsonb_array_elements(
        coalesce(a->'bands','[]')||coalesce(b->'bands','[]')) row
$$;

CREATE FUNCTION relay_hosted.text_purchase_terms(p relay_hosted.text_purchase_rates) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT jsonb_strip_nulls(jsonb_build_object('input',(p).input_rate::text,'output',(p).output_rate::text,
        'cached',(p).cached_rate::text,'short',c.short_rate::text,'long',c.long_rate::text,
        'bands',CASE WHEN (p).context_bands<>'[]' THEN (p).context_bands END))
    FROM (SELECT 1) x LEFT JOIN relay_hosted.text_cache_purchase_rates c ON (c.item,c.revision)=((p).item,(p).revision)
$$;

CREATE FUNCTION relay_hosted.text_offer_terms(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_rates(o)||jsonb_strip_nulls(jsonb_build_object('short',c.short_rate::text,'long',c.long_rate::text,
        'bands',CASE WHEN (o).context_bands<>'[]' THEN (o).context_bands END))
    FROM (SELECT 1) x LEFT JOIN relay_hosted.text_cache_sale_rates c ON c.offer_id=(o).id
$$;

CREATE FUNCTION relay_hosted.text_terms_fit(sale jsonb, cost jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT NOT EXISTS (
        SELECT FROM relay_hosted.text_price_edges(sale,cost) n
        CROSS JOIN LATERAL jsonb_each_text(relay_hosted.text_price_at(cost,n::bigint+1)) p
        WHERE p.key IN ('input','output','cached','short','long')
          AND p.value::numeric>(relay_hosted.text_price_at(sale,n::bigint+1)->>p.key)::numeric
    )
$$;

CREATE FUNCTION relay_hosted.valid_text_price_overrides(terms jsonb, ceiling integer, allowed text[]) RETURNS boolean
    LANGUAGE plpgsql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
DECLARE b jsonb; n integer; prev integer:=0;
BEGIN
    IF jsonb_typeof(terms)<>'object' OR terms-allowed-'bands'<>'{}' OR EXISTS(
        SELECT FROM jsonb_each(terms-'bands') e
        WHERE jsonb_typeof(e.value)<>'string' OR e.value#>>'{}' !~ '^(0|[1-9][0-9]{0,11})\.[0-9]{12}$'
    ) THEN RETURN false; END IF;
    IF NOT terms?'bands' THEN RETURN true; END IF;
    IF jsonb_typeof(terms->'bands')<>'array' THEN RETURN false; END IF;
    IF jsonb_array_length(terms->'bands')>8 THEN RETURN false; END IF;
    FOR b IN SELECT value FROM jsonb_array_elements(terms->'bands') LOOP
        IF jsonb_typeof(b)<>'object' OR b-ARRAY['after','rates']<>'{}'
            OR jsonb_typeof(b->'after') IS DISTINCT FROM 'number' OR b->>'after' !~ '^[1-9][0-9]{0,6}$'
            OR jsonb_typeof(b->'rates') IS DISTINCT FROM 'object' OR b->'rates'='{}'
            OR (b->'rates')-allowed<>'{}' THEN RETURN false; END IF;
        n:=(b->>'after')::integer;
        IF n<=prev OR n>=ceiling OR NOT relay_hosted.valid_text_price_overrides(b->'rates',0,allowed)
            THEN RETURN false; END IF;
        prev:=n;
    END LOOP;
    RETURN true;
END $$;

-- A paid request keeps its own offer. A newly priced supplier can enter
-- that offer's rotation only if its current purchase terms still fit.
CREATE FUNCTION relay_hosted.affordable_text_offer_supply(o relay_hosted.text_offers)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT i.* FROM relay_hosted.text_inventory anchor
    CROSS JOIN LATERAL relay_hosted.text_compatible_supply(o.scope_id,o.model,o.max_input_bytes,o.max_output_tokens,
        o.tokens_per_byte,o.overhead_tokens,o.close_after_s,true,anchor.wire_api) i
    JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(i.id,i.rate_revision)
    WHERE anchor.id=o.inventory_id AND relay_hosted.text_terms_fit(
        relay_hosted.text_offer_terms(o),relay_hosted.text_purchase_terms(p))
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates s
            JOIN relay_hosted.gemini_cache_purchase_rates p ON (p.item,p.revision)=(i.id,i.rate_revision)
            WHERE s.offer_id=o.id AND (p.creation_rate>s.creation_rate OR p.storage_rate>s.storage_rate))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_offer_supply(o relay_hosted.text_offers)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$ SELECT * FROM relay_hosted.affordable_text_offer_supply(o) $$;

CREATE FUNCTION relay_hosted.text_marked_rates(cost jsonb, percent numeric, overrides jsonb)
    RETURNS jsonb LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH rates AS (
        SELECT key, value::numeric AS cost
        FROM jsonb_each_text(cost)
    ), proposal AS (
        SELECT key,cost,
            coalesce((overrides->>key)::numeric,ceil(cost*percent*1e10)/1e12) AS sale
        FROM rates
    )
    SELECT CASE WHEN bool_and(sale>=cost AND sale<1e12) AND overrides-ARRAY(SELECT key FROM rates)='{}'
        THEN jsonb_object_agg(key,(sale::numeric(30,12))::text) END FROM proposal
$$;

CREATE FUNCTION relay_hosted.text_supplier_rates(p relay_hosted.text_purchase_rates, percent numeric, overrides jsonb)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH cost AS MATERIALIZED (SELECT relay_hosted.text_purchase_terms(p) AS terms),
    rows AS (
        SELECT n,relay_hosted.text_marked_rates(relay_hosted.text_price_at(cost.terms,n::bigint+1),percent,
            relay_hosted.text_price_at(overrides,n::bigint+1)) AS rates
        FROM cost CROSS JOIN LATERAL relay_hosted.text_price_edges(cost.terms,overrides) n
    ), base AS (SELECT rates FROM rows WHERE n=0)
    SELECT CASE WHEN (SELECT count(*) FROM rows)<=9 AND NOT EXISTS(SELECT FROM rows WHERE rates IS NULL) THEN base.rates||
        coalesce((SELECT jsonb_build_object('bands',jsonb_agg(jsonb_build_object('after',n,'rates',rows.rates) ORDER BY n))
            FROM rows WHERE n>0 HAVING count(*)>0),'{}') END FROM base
$$;

CREATE FUNCTION relay_hosted.text_supplier_binding_ready(b relay_hosted.text_supply_binding) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT NOT EXISTS(SELECT FROM relay_hosted.text_route_waits w
        WHERE (w.source_id,w.model)=((b).source_id,(b).model) AND w.not_before>statement_timestamp())
$$;

CREATE FUNCTION relay_hosted.text_base_prices(terms jsonb) RETURNS jsonb
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$ SELECT terms-ARRAY['short','long','bands'] $$;

CREATE FUNCTION relay_hosted.text_supplier_price_view(iid uuid, i relay_hosted.text_inventory, p relay_hosted.text_purchase_rates)
    RETURNS jsonb LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT jsonb_build_object('percent',s.percent::text,'overrides',coalesce(s.overrides,'{}'),
        'terms',proposal.rates,'rates',relay_hosted.text_base_prices(proposal.rates),
        'selected',coalesce(ch.item=i.id AND proposal.rates=ch.terms,false),
        'available',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) b WHERE b.id=i.id
            AND relay_hosted.text_supplier_binding_ready(b)))
    FROM (SELECT 1) singleton
    LEFT JOIN relay_hosted.text_supplier_prices s ON (s.installation_id,s.source_id,s.model,s.wire)=(iid,i.source_id,i.model,i.wire_api)
    LEFT JOIN relay_hosted.latest_text_source_markup m ON m.source_id=i.source_id
    LEFT JOIN relay_hosted.latest_text_sale_review q ON (q.scope_id,q.model)=(i.scope_id,i.model)
    LEFT JOIN relay_hosted.text_supplier_choices ch ON (ch.scope_id,ch.model,ch.review_revision)=(q.scope_id,q.model,q.revision)
    CROSS JOIN LATERAL (SELECT CASE WHEN p.revision IS NOT NULL THEN relay_hosted.text_supplier_rates(p,
        coalesce(s.percent,100+m.percent,100),coalesce(s.overrides,'{}')) END AS rates) proposal
$$;

CREATE FUNCTION relay_hosted.text_terms_increase(sale jsonb, previous jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_price_edges(sale,previous) n
        CROSS JOIN LATERAL jsonb_each_text(relay_hosted.text_price_at(sale,n::bigint+1)) r
        WHERE r.value::numeric>coalesce((relay_hosted.text_price_at(previous,n::bigint+1)->>r.key)::numeric,0))
$$;

CREATE FUNCTION relay_hosted.text_reviewed_terms(q relay_hosted.text_sale_reviews, before relay_hosted.text_offers, rates jsonb)
    RETURNS jsonb LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(
        (SELECT c.terms FROM relay_hosted.text_supplier_choices c
            WHERE (c.scope_id,c.model,c.review_revision)=((q).scope_id,(q).model,(q).revision)),
        coalesce(relay_hosted.text_offer_terms(before),'{}')||rates)
$$;

CREATE FUNCTION relay_hosted.write_catalog_text_offer(i relay_hosted.text_inventory,
    old relay_hosted.text_offers, terms jsonb, sale_rev bigint, stamp timestamptz)
    RETURNS relay_hosted.text_offers LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE new_offer relay_hosted.text_offers; keep_default boolean;
BEGIN
    SELECT coalesce(c.default_responses_write,false) INTO keep_default
        FROM relay_hosted.text_cache_sale_rates c WHERE c.offer_id=old.id;
    IF (keep_default AND NOT terms?'short') OR (EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates c
            WHERE c.offer_id=old.id) AND i.wire_api<>'gemini')
        THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model cache terms changed'; END IF;
    INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
        max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s,
        sale_review_revision,created_at,context_bands)
    SELECT gen_random_uuid(),i.id,i.scope_id,i.source_id,i.provider_revision,i.base_url,i.model,coalesce(max(o.revision),0)+1,
        i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,i.overhead_tokens,
        (terms->>'input')::numeric,(terms->>'cached')::numeric,(terms->>'output')::numeric,i.close_after_s,
        sale_rev,stamp,coalesce(terms->'bands','[]')
    FROM relay_hosted.text_offers o WHERE (o.scope_id,o.model)=(i.scope_id,i.model) RETURNING * INTO new_offer;
    INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate,long_rate,default_responses_write)
        SELECT new_offer.id,(terms->>'short')::numeric,(terms->>'long')::numeric,coalesce(keep_default,false)
        WHERE terms ?| ARRAY['short','long'];
    INSERT INTO relay_hosted.gemini_cache_sale_rates(offer_id,creation_rate,storage_rate)
        SELECT new_offer.id,c.creation_rate,c.storage_rate FROM relay_hosted.gemini_cache_sale_rates c WHERE c.offer_id=old.id;
    RETURN new_offer;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.apply_catalog_model_price(origin text, tag bytea,
    ctl relay_hosted.service_control, requested text, official jsonb, official_until bigint, activating boolean)
    RETURNS text LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE basis relay_hosted.text_model_rules; head relay_hosted.text_publication_revisions;
    review relay_hosted.text_sale_reviews; rates jsonb; terms jsonb; outcome text; official_used boolean:=false;
    anchor relay_hosted.text_inventory; chosen uuid; last relay_hosted.text_offers; new_offer relay_hosted.text_offers;
    stamp timestamptz;
BEGIN
    SELECT * INTO review FROM relay_hosted.latest_text_sale_review r
        WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested);
    SELECT item INTO chosen FROM relay_hosted.text_supplier_choices c
        WHERE (c.scope_id,c.model,c.review_revision)=(review.scope_id,review.model,review.revision);
    SELECT r.* INTO basis FROM relay_hosted.text_model_rules r
        JOIN relay_hosted.text_inventory i ON i.id=r.id
        WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested) AND r.admitted
            AND (r.enabled OR r.id=chosen OR chosen IS NULL
                AND EXISTS(SELECT FROM relay_hosted.current_text_inventory c WHERE c.id=i.id))
        ORDER BY r.enabled DESC,
            EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) p WHERE p.rate_revision IS NOT NULL) DESC,
            r.draft IS NOT NULL DESC,r.id LIMIT 1;
    IF basis.id IS NULL THEN RETURN 'inactive'; END IF;
    SELECT * INTO STRICT anchor FROM relay_hosted.text_inventory i WHERE i.id=basis.id;
    SELECT * INTO head FROM relay_hosted.text_publication_revisions r
        WHERE (r.installation_id,r.model)=(ctl.installation_id,requested) ORDER BY r.revision DESC LIMIT 1;
    rates:=coalesce(review.rates,basis.draft);
    SELECT * INTO last FROM relay_hosted.text_offers o WHERE o.id=coalesce(basis.last_offer,head.terms_offer_id);
    terms:=relay_hosted.text_reviewed_terms(review,last,rates);
    IF basis.enabled AND (rates IS NULL OR terms=relay_hosted.text_offer_terms(last)) THEN
        IF activating AND NOT EXISTS(SELECT FROM relay_hosted.text_offers o
            CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s WHERE o.id=basis.last_offer)
            THEN RETURN 'below_cost'; END IF;
        RETURN 'applied';
    END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_publication_plans p
        WHERE (p.installation_id,p.model)=(ctl.installation_id,requested) AND p.resolution IS NULL) THEN
        RETURN CASE WHEN activating AND basis.enabled THEN 'applied' ELSE 'plan_pending' END;
    END IF;
    IF rates IS NULL THEN
        rates:=(SELECT relay_hosted.text_rates(o) FROM relay_hosted.text_offers o WHERE o.id=head.terms_offer_id);
        IF rates IS NULL AND official_until>extract(epoch FROM clock_timestamp()) THEN
            rates:=official;
            official_used:=true;
        END IF;
        IF relay_hosted.valid_text_rates(rates) IS DISTINCT FROM true THEN RETURN 'price_required'; END IF;
        terms:=relay_hosted.text_reviewed_terms(review,last,rates);
    END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(anchor,true) s WHERE s.rate_revision IS NOT NULL)
        THEN RETURN 'purchase_required'; END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(anchor,true) s
        JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(s.id,s.rate_revision)
        WHERE relay_hosted.text_terms_fit(terms,relay_hosted.text_purchase_terms(p))) THEN RETURN 'below_cost'; END IF;
    IF last.id IS NOT NULL AND EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=last.inventory_id
        AND i.wire_api<>anchor.wire_api) AND (terms ?| ARRAY['short','long']
            OR EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates c WHERE c.offer_id=last.id))
        THEN RETURN 'inactive'; END IF;
    IF chosen IS NOT NULL OR last.context_bands<>'[]' THEN
        IF head.revision IS NOT NULL AND relay_hosted.text_terms_increase(terms,relay_hosted.text_offer_terms(last)) THEN
            RETURN relay_hosted.change_model_publication_plan(origin,tag,gen_random_uuid(),requested,head.revision,
                'price',NULL,ceil(extract(epoch FROM clock_timestamp()))::bigint+86401,rates,
                'Price update',ctl.qualification_scope_ref,review.revision,false);
        END IF;
        PERFORM FROM relay_hosted.text_model_rules r WHERE r.id=basis.id FOR NO KEY UPDATE;
        stamp:=clock_timestamp();
        IF official_used AND official_until<=extract(epoch FROM stamp) THEN RETURN 'price_required'; END IF;
        new_offer:=relay_hosted.write_catalog_text_offer(anchor,last,terms,review.revision,stamp);
        UPDATE relay_hosted.text_model_rules r SET last_offer=new_offer.id,enabled=true,revision=r.revision+1,
            first_live_revision=CASE WHEN r.enabled THEN r.first_live_revision ELSE new_offer.revision END WHERE r.id=basis.id;
        INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at)
            VALUES(ctl.installation_id,requested,coalesce(head.revision,0)+1,new_offer.id,true,stamp);
        RETURN 'applied';
    END IF;
    IF coalesce(review.rates,basis.draft) IS NULL THEN
        outcome:=relay_hosted.change_text_rule_internal(origin,tag,basis.id,gen_random_uuid(),basis.revision,
            'save',rates,NULL,NULL,NULL,NULL,NULL,NULL,false);
        IF outcome<>'applied' THEN RETURN outcome; END IF;
        basis.revision:=basis.revision+1;
    END IF;
    outcome:=relay_hosted.change_text_rule_internal(origin,tag,basis.id,gen_random_uuid(),basis.revision,
        'publish','{}',NULL,NULL,NULL,NULL,NULL,NULL,true);
    IF outcome='applied' AND official_used AND official_until<=extract(epoch FROM clock_timestamp())
        THEN RETURN 'price_required'; END IF;
    IF outcome='notice_required' AND basis.enabled AND review.revision IS NOT NULL THEN
        outcome:=relay_hosted.change_model_publication_plan(origin,tag,gen_random_uuid(),requested,head.revision,
            'price',NULL,ceil(extract(epoch FROM clock_timestamp()))::bigint+86401,rates,
            'Price update',ctl.qualification_scope_ref,review.revision,false);
    END IF;
    RETURN outcome;
END $$;

-- Caller owns the authenticated session, vault, model and plan locks.
CREATE FUNCTION relay_hosted.change_text_supplier_price(origin text, tag bytea, ctl relay_hosted.service_control,
    actor uuid, target_item uuid, op uuid, expected bigint, action text, data jsonb)
    RETURNS text LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE i relay_hosted.text_inventory; rule relay_hosted.text_model_rules; prior relay_hosted.text_rule_changes;
    live relay_hosted.text_inventory; review_revision bigint;
    result text; rate relay_hosted.text_purchase_rates; rates jsonb; overrides jsonb; pct numeric;
    ceiling integer; allowed text[]:=ARRAY['input','cached','output'];
BEGIN
    IF action NOT IN ('supplier_save','supplier_use','purchase_save') OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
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
    IF NOT rule.admitted OR rule.revision<>expected OR NOT EXISTS(
        SELECT FROM relay_hosted.text_basis_supply(i,action='supplier_use') b WHERE b.id=target_item
    ) THEN RETURN 'conflict'; END IF;
    ceiling:=CASE WHEN i.wire_api IN ('messages','responses') THEN
        i.max_input_bytes*i.tokens_per_byte+i.overhead_tokens ELSE 0 END;
    IF i.wire_api IN ('messages','responses') THEN allowed:=allowed||ARRAY['short','long']; END IF;
    SELECT * INTO rate FROM relay_hosted.text_purchase_rates r WHERE (r.item,r.revision)=(target_item,rule.purchase_revision);
    IF action='purchase_save' THEN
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
        UPDATE relay_hosted.text_model_rules r SET purchase_revision=review_revision, revision=r.revision+1 WHERE r.id=target_item;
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
        UPDATE relay_hosted.text_model_rules r SET revision=r.revision+1 WHERE r.id=target_item;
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
        -- One operator action owns one receipt and one review. A nested
        -- 'save' would consume the same (item, expected) revision twice.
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
    RETURN 'applied';
END $$;

ALTER TABLE relay_hosted.text_rule_changes DROP CONSTRAINT text_rule_changes_action_check,
    ADD CONSTRAINT text_rule_changes_action_check CHECK (action IN
        ('admit','save','review','publish','suspend','supplier_save','supplier_use','purchase_save'));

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
    IF action IN ('supplier_save','supplier_use','purchase_save') THEN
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

CREATE OR REPLACE FUNCTION relay_hosted.owner_text_rules(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('id',i.id,'model',i.model,
        'source_id',i.source_id,'source',i.source_label,'proxy',i.uses_proxy,'wire',i.wire_api,
        'serving',relay_hosted.source_serving_view(h.id,i.source_id),
        'revision',r.revision::text,'admitted',r.admitted AND current_binding.active,'enabled',r.enabled,
        'pool_access',jsonb_build_object('enabled',relay_hosted.text_pool_model_enabled(i.scope_id,i.model),
            'revision',coalesce(a.revision,0)::text),
        'ready',c.id IS NOT NULL AND NOT relay_hosted.text_inventory_fenced(i.id),
        'supply_ready',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) p WHERE p.rate_revision IS NOT NULL),
        'purchase',CASE WHEN p.item IS NOT NULL AND current_binding.active THEN
            jsonb_build_object('input',p.input_rate::text,'cached',p.cached_rate::text,'output',p.output_rate::text) END,
        'purchase_terms',CASE WHEN p.item IS NOT NULL AND current_binding.active THEN relay_hosted.text_purchase_terms(p) END,
        'context_limit',CASE WHEN i.wire_api IN ('responses','messages')
            THEN i.max_input_bytes*i.tokens_per_byte+i.overhead_tokens ELSE 0 END,
        'cache_evidence',coalesce((SELECT bit_or(e.lifetimes)::integer FROM relay_hosted.text_cache_checks e
            WHERE (e.item,e.revision)=(i.id,p.revision) AND e.valid_until>statement_timestamp()),0),
        'supplier_price',CASE WHEN r.admitted AND current_binding.active THEN relay_hosted.text_supplier_price_view(h.id,i,p) END,
        'source_markup',jsonb_build_object('revision',coalesce(m.revision,0)::text,'percent',m.percent::text),
        'sale_rule',jsonb_build_object('revision',coalesce(q.revision,0)::text,'mode',coalesce(q.mode,'fixed'),
            'percent',q.percent::text,'stale',q.inputs IS NOT NULL AND q.inputs<>relay_hosted.text_price_inputs(i,q.mode='api_default'),
            'below_cost',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,false) cost WHERE
                (draft.rates->>'input')::numeric<cost.input_rate OR (draft.rates->>'cached')::numeric<cost.cached_rate
                OR (draft.rates->>'output')::numeric<cost.output_rate)),
        'draft',draft.rates,'effective',CASE WHEN l.id IS NOT NULL THEN relay_hosted.text_rates(o) END,
        'effective_terms',CASE WHEN l.id IS NOT NULL THEN relay_hosted.text_offer_terms(o) END)
        ORDER BY i.model,i.source_label,i.id),'[]') FROM relay_hosted.text_inventory i
        JOIN relay_hosted.text_model_rules r ON r.id=i.id JOIN relay_hosted.service_control s ON s.qualification_scope_ref=i.scope_id
        JOIN relay_hosted.installations h ON h.id=s.installation_id AND h.public_origin=origin
        LEFT JOIN relay_hosted.text_pool_model_access a ON (a.installation_id,a.model)=(h.id,i.model)
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(h.id,i.source_id)
        LEFT JOIN relay_hosted.current_text_inventory c ON c.id=i.id LEFT JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        LEFT JOIN relay_hosted.active_text_listings l ON l.id=o.id
        LEFT JOIN relay_hosted.text_purchase_rates p ON p.item=i.id AND p.revision=r.purchase_revision
        LEFT JOIN relay_hosted.latest_text_source_markup m ON m.source_id=i.source_id
        LEFT JOIN relay_hosted.latest_text_sale_review q ON q.scope_id=i.scope_id AND q.model=i.model
        CROSS JOIN LATERAL (SELECT coalesce(q.rates,r.draft) AS rates) draft
        CROSS JOIN LATERAL (SELECT i.inventory_epoch=coalesce(v.inventory_epoch,0) AS active) current_binding
        WHERE current_binding.active OR r.enabled);
END $$;

REVOKE ALL ON FUNCTION
    relay_hosted.affordable_text_offer_supply(relay_hosted.text_offers),
    relay_hosted.text_supplier_rates(relay_hosted.text_purchase_rates,numeric,jsonb),
    relay_hosted.text_marked_rates(jsonb,numeric,jsonb),relay_hosted.text_price_at(jsonb,bigint),
    relay_hosted.text_price_edges(jsonb,jsonb),relay_hosted.text_purchase_terms(relay_hosted.text_purchase_rates),
    relay_hosted.text_offer_terms(relay_hosted.text_offers),relay_hosted.text_terms_fit(jsonb,jsonb),
    relay_hosted.valid_text_price_overrides(jsonb,integer,text[]),relay_hosted.text_base_prices(jsonb),
    relay_hosted.text_terms_increase(jsonb,jsonb),relay_hosted.text_reviewed_terms(relay_hosted.text_sale_reviews,relay_hosted.text_offers,jsonb),
    relay_hosted.write_catalog_text_offer(relay_hosted.text_inventory,relay_hosted.text_offers,jsonb,bigint,timestamptz),
    relay_hosted.text_supplier_binding_ready(relay_hosted.text_supply_binding),
    relay_hosted.text_supplier_price_view(uuid,relay_hosted.text_inventory,relay_hosted.text_purchase_rates),
    relay_hosted.change_text_supplier_price(text,bytea,relay_hosted.service_control,uuid,uuid,uuid,bigint,text,jsonb)
    FROM PUBLIC;
