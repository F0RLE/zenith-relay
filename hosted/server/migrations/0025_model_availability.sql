-- The access switch controls admission. Stored tariff revisions are retained
-- independently so disabling a model never reprices an existing hold.
CREATE OR REPLACE FUNCTION relay_hosted.text_pool_model_enabled(scope uuid, requested text) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.service_control s
        LEFT JOIN relay_hosted.text_pool_model_access a
            ON (a.installation_id,a.model)=(s.installation_id,requested)
        WHERE s.qualification_scope_ref=scope AND a.enabled IS DISTINCT FROM false
            AND (EXISTS(SELECT FROM relay_hosted.text_model_rules r
                    WHERE (r.scope_id,r.model)=(scope,requested) AND r.enabled AND r.admitted)
                OR EXISTS(SELECT FROM relay_hosted.text_offers o
                    JOIN relay_hosted.image_generation_offers i ON i.offer_id=o.id
                    WHERE (o.scope_id,o.model)=(scope,requested))))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_model_choices(origin text, scope uuid) RETURNS SETOF text
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT model COLLATE "C" FROM relay_hosted.text_status_publications
        WHERE public_origin=origin AND scope_id=scope AND relay_hosted.text_pool_model_enabled(scope,model)
    UNION
    SELECT o.model FROM relay_hosted.live_image_offers(origin,statement_timestamp()) a
        JOIN relay_hosted.text_offers o ON o.id=a.offer_id
        WHERE o.scope_id=scope
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_text_rules(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('id',i.id,'model',i.model,
        'source_id',i.source_id,'source',i.source_label,'proxy',i.uses_proxy,
        'serving',relay_hosted.source_serving_view(h.id,i.source_id),
        'revision',r.revision::text,'admitted',r.admitted AND current_binding.active,'enabled',r.enabled,
        'pool_access',jsonb_build_object('enabled',relay_hosted.text_pool_model_enabled(i.scope_id,i.model),
            'revision',coalesce(a.revision,0)::text),
        'ready',c.id IS NOT NULL AND NOT relay_hosted.text_inventory_fenced(i.id),
        'supply_ready',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) p WHERE p.rate_revision IS NOT NULL),
        'purchase',CASE WHEN p.item IS NOT NULL AND current_binding.active THEN
            jsonb_build_object('input',p.input_rate::text,'cached',p.cached_rate::text,'output',p.output_rate::text) END,
        'source_markup',jsonb_build_object('revision',coalesce(m.revision,0)::text,'percent',m.percent::text),
        'sale_rule',jsonb_build_object('revision',coalesce(q.revision,0)::text,'mode',coalesce(q.mode,'fixed'),
            'percent',q.percent::text,'stale',q.inputs IS NOT NULL AND q.inputs<>relay_hosted.text_price_inputs(i,q.mode='api_default'),
            'below_cost',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,false) cost WHERE
                (draft.rates->>'input')::numeric<cost.input_rate OR (draft.rates->>'cached')::numeric<cost.cached_rate
                OR (draft.rates->>'output')::numeric<cost.output_rate)),
        'draft',draft.rates,'effective',CASE WHEN l.id IS NOT NULL THEN relay_hosted.text_rates(o) END)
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

-- Caller holds the vault and model-plan locks. Reuse the existing pricing
-- validation, accounting terms and advance-notice transaction.
CREATE FUNCTION relay_hosted.apply_catalog_model_price(origin text, tag bytea,
    ctl relay_hosted.service_control, requested text, official jsonb, official_until bigint, activating boolean)
    RETURNS text LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE basis relay_hosted.text_model_rules; head relay_hosted.text_publication_revisions;
    review relay_hosted.text_sale_reviews; rates jsonb; outcome text; official_used boolean:=false;
BEGIN
    SELECT r.* INTO basis FROM relay_hosted.text_model_rules r
        JOIN relay_hosted.text_inventory i ON i.id=r.id
        WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested) AND r.admitted
            AND (r.enabled OR EXISTS(SELECT FROM relay_hosted.current_text_inventory c WHERE c.id=i.id))
        ORDER BY r.enabled DESC,
            EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) p WHERE p.rate_revision IS NOT NULL) DESC,
            r.draft IS NOT NULL DESC,r.id LIMIT 1;
    IF basis.id IS NULL THEN RETURN 'inactive'; END IF;
    SELECT * INTO head FROM relay_hosted.text_publication_revisions r
        WHERE (r.installation_id,r.model)=(ctl.installation_id,requested) ORDER BY r.revision DESC LIMIT 1;
    SELECT * INTO review FROM relay_hosted.latest_text_sale_review r
        WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested);
    rates:=coalesce(review.rates,basis.draft);
    IF basis.enabled AND (rates IS NULL OR rates=(SELECT relay_hosted.text_rates(o)
        FROM relay_hosted.text_offers o WHERE o.id=basis.last_offer)) THEN RETURN 'applied'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_publication_plans p
        WHERE (p.installation_id,p.model)=(ctl.installation_id,requested) AND p.resolution IS NULL) THEN
        -- Access may be restored at the current price without editing its notice.
        RETURN CASE WHEN activating AND basis.enabled THEN 'applied' ELSE 'plan_pending' END;
    END IF;
    IF rates IS NULL THEN
        rates:=(SELECT relay_hosted.text_rates(o) FROM relay_hosted.text_offers o WHERE o.id=head.terms_offer_id);
        IF rates IS NULL AND official_until>extract(epoch FROM clock_timestamp()) THEN
            rates:=official;
            official_used:=true;
        END IF;
        IF relay_hosted.valid_text_rates(rates) IS DISTINCT FROM true THEN RETURN 'price_required'; END IF;
        outcome:=relay_hosted.change_text_rule_internal(origin,tag,basis.id,gen_random_uuid(),basis.revision,
            'save',rates,NULL,NULL,NULL,NULL,NULL,NULL,false);
        IF outcome<>'applied' THEN RETURN outcome; END IF;
        basis.revision:=basis.revision+1;
    END IF;
    outcome:=relay_hosted.change_text_rule_internal(origin,tag,basis.id,gen_random_uuid(),basis.revision,
        'publish','{}',NULL,NULL,NULL,NULL,NULL,NULL,true);
    IF outcome='applied' AND official_used
        AND official_until<=extract(epoch FROM clock_timestamp()) THEN RETURN 'price_required'; END IF;
    IF outcome='notice_required' AND basis.enabled AND review.revision IS NOT NULL THEN
        outcome:=relay_hosted.change_model_publication_plan(origin,tag,gen_random_uuid(),requested,head.revision,
            'price',NULL,ceil(extract(epoch FROM clock_timestamp()))::bigint+86401,rates,
            'Price update',ctl.qualification_scope_ref,review.revision,false);
    END IF;
    RETURN outcome;
END $$;

CREATE FUNCTION relay_hosted.change_catalog_price(origin text, tag bytea, item uuid, op uuid,
    expected bigint, action text, data jsonb) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control; requested text;
    result text; replay boolean;
BEGIN
    IF action NOT IN ('save','review') THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin;
    SELECT i.model INTO requested FROM relay_hosted.text_inventory i WHERE i.id=item;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    IF ctl.mode<>'qualification' OR NOT EXISTS(SELECT FROM relay_hosted.text_inventory i
        WHERE i.id=item AND i.scope_id=ctl.qualification_scope_ref) THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    replay:=EXISTS(SELECT FROM relay_hosted.text_rule_changes c WHERE c.operation=op);
    result:=relay_hosted.change_text_rule(origin,tag,item,op,expected,action,data,NULL,NULL,NULL,NULL,NULL,NULL);
    IF result='applied' AND NOT replay AND (action='review' OR data ?| ARRAY['sale','input'])
        AND relay_hosted.text_pool_model_enabled(ctl.qualification_scope_ref,requested) THEN
        result:=relay_hosted.apply_catalog_model_price(origin,tag,ctl,requested,NULL,NULL,false);
        IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=result; END IF;
    END IF;
    RETURN result;
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN result;
END $$;

CREATE FUNCTION relay_hosted.change_catalog_model_access(origin text, tag bytea, requested text,
    expected bigint, allow boolean, official jsonb, official_until bigint) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control; current_access relay_hosted.text_pool_model_access;
    access jsonb; result text;
BEGIN
    IF origin IS NULL OR tag IS NULL OR requested IS NULL OR expected IS NULL OR allow IS NULL
        OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR requested COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$' THEN RETURN '{"error":"invalid"}'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' THEN RETURN '{"error":"conflict"}'; END IF;
    IF allow THEN
        PERFORM pg_advisory_xact_lock_shared(98653249,1);
        PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
        SELECT a.* INTO current_access FROM relay_hosted.text_pool_model_access a
            WHERE (a.installation_id,a.model)=(ctl.installation_id,requested);
        IF coalesce(current_access.revision,0)<>expected THEN
            RETURN relay_hosted.change_text_pool_model_access(origin,tag,requested,expected,allow);
        END IF;
        -- Image offers are created by the operator's explicit publish-image command.
        IF EXISTS(SELECT FROM relay_hosted.text_model_rules r
                WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested) AND r.enabled)
            OR NOT EXISTS(SELECT FROM relay_hosted.text_offers o JOIN relay_hosted.image_generation_offers a ON a.offer_id=o.id
                WHERE (o.scope_id,o.model)=(ctl.qualification_scope_ref,requested)) THEN
            result:=relay_hosted.apply_catalog_model_price(origin,tag,ctl,requested,official,official_until,true);
            IF result<>'applied' THEN
                access:=CASE WHEN result='denied' THEN NULL ELSE jsonb_build_object('error',result) END;
                RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=result;
            END IF;
        END IF;
    END IF;
    access:=relay_hosted.change_text_pool_model_access(origin,tag,requested,expected,allow);
    IF access IS NULL OR access ? 'error' THEN
        RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE='model access changed';
    END IF;
    IF allow AND access->>'revision'='0' THEN
        INSERT INTO relay_hosted.text_pool_model_access(installation_id,model,enabled,revision)
            VALUES(ctl.installation_id,requested,true,1);
        access:=jsonb_build_object('enabled',true,'revision','1');
    END IF;
    RETURN access;
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN access;
END $$;

REVOKE ALL ON FUNCTION
    relay_hosted.apply_catalog_model_price(text,bytea,relay_hosted.service_control,text,jsonb,bigint,boolean),
    relay_hosted.change_catalog_price(text,bytea,uuid,uuid,bigint,text,jsonb),
    relay_hosted.change_catalog_model_access(text,bytea,text,bigint,boolean,jsonb,bigint) FROM PUBLIC;
