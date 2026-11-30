-- Historical rows retain their authenticator attribution. New catalog changes
-- record the owner and the exact operation under the current browser session.
ALTER TABLE relay_hosted.text_supply_policies ALTER COLUMN confirmed_by DROP NOT NULL;
ALTER TABLE relay_hosted.text_publication_plans ALTER COLUMN confirmer DROP NOT NULL;
ALTER TABLE relay_hosted.text_publication_plans DROP CONSTRAINT text_publication_plans_check4;
ALTER TABLE relay_hosted.text_publication_plans ADD CONSTRAINT text_publication_plan_cancellation CHECK (
    (resolution IS NOT DISTINCT FROM 'cancelled')=(cancel_operation IS NOT NULL)
    AND (cancel_operation IS NULL)=(cancelled_by IS NULL)
    AND (cancel_confirmer IS NULL OR cancel_operation IS NOT NULL));

CREATE OR REPLACE FUNCTION relay_hosted.change_text_rule_internal(origin text,tag bytea,item_id uuid,op uuid,rev bigint,act text,data jsonb,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint,preserve_cache_rates boolean)
RETURNS text LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; r relay_hosted.text_model_rules; i relay_hosted.text_inventory;
    prior relay_hosted.text_rule_changes; old relay_hosted.text_offers; review relay_hosted.text_sale_reviews;
    publication relay_hosted.text_publication_revisions; terms relay_hosted.text_offers; change_terms boolean;
    new_id uuid; n bigint; mode text; sale jsonb; cost jsonb; draft jsonb; inputs jsonb; intent jsonb;
    markup jsonb; pct numeric; default_pct numeric; default_rev bigint; source uuid; lifecycle relay_hosted.source_serving;
    ready boolean; priced boolean; stamp timestamptz;
BEGIN
    IF item_id IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR rev IS NULL OR rev NOT BETWEEN 0 AND 9223372036854775806
        OR act IS NULL OR act NOT IN ('save','review','admit','publish','suspend') OR data IS NULL
        OR (act IN ('admit','publish') AND data<>'{}'::jsonb)
        OR proof_credential IS NOT NULL
        OR (preserve_cache_rates AND act<>'publish') THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rule-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    intent:=CASE WHEN act='review' THEN data->'rule' ELSE data END;
    SELECT * INTO prior FROM relay_hosted.text_rule_changes WHERE operation=op;
    IF FOUND THEN RETURN CASE WHEN (prior.item,prior.expected,prior.actor,prior.action,prior.payload)
        =(item_id,rev,ss.user_id,act,intent) THEN 'applied' ELSE 'conflict' END; END IF;
    -- Older reasonless operations can be replayed, never created.
    IF act='suspend' AND NOT (jsonb_typeof(data)='object' AND data-'suspension_reason'='{}'::jsonb
        AND data->>'suspension_reason' IN ('security','capacity','authorization')) IS TRUE THEN RETURN 'invalid'; END IF;

    SELECT * INTO i FROM relay_hosted.text_inventory WHERE id=item_id;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.service_control s WHERE s.installation_id=iid AND s.mode='qualification'
        AND s.qualification_scope_ref=i.scope_id) THEN RETURN 'inactive'; END IF;
    IF act IN ('admit','review','publish') OR (act='save' AND data ? 'source_markup') THEN
        PERFORM pg_advisory_xact_lock_shared(98653249,1);
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||i.scope_id::text||':'||i.model,0));
    IF act='review' OR (act='save' AND data ?| ARRAY['input','sale']) THEN
        -- Keep the dispatch lock order: live rule, then supplying rule.
        PERFORM FROM relay_hosted.text_model_rules x
            WHERE (x.scope_id,x.model)=(i.scope_id,i.model) AND x.enabled FOR NO KEY UPDATE;
    END IF;
    SELECT * INTO STRICT r FROM relay_hosted.text_model_rules WHERE id=item_id FOR NO KEY UPDATE;
    IF r.revision<>rev THEN RETURN 'conflict'; END IF;
    IF act IN ('publish','suspend') THEN
        SELECT * INTO publication FROM relay_hosted.text_publication_revisions x
            WHERE (x.installation_id,x.model)=(iid,i.model) ORDER BY x.revision DESC LIMIT 1;
    END IF;
    SELECT * INTO lifecycle FROM relay_hosted.source_serving s WHERE (s.installation_id,s.source_id)=(iid,i.source_id);
    IF (act='admit' AND lifecycle.paused) OR (i.inventory_epoch<>coalesce(lifecycle.inventory_epoch,0)
        AND (act='admit' OR NOT r.enabled OR (act='save' AND data ?| ARRAY['purchase','source_markup'])))
        THEN RETURN 'inactive'; END IF;
    SELECT * INTO review FROM relay_hosted.latest_text_sale_review q WHERE q.scope_id=i.scope_id AND q.model=i.model;

    IF act='save' THEN
        IF NOT r.admitted OR jsonb_typeof(data)<>'object' THEN RETURN 'invalid'; END IF;
        IF relay_hosted.valid_text_rates(data) THEN
            sale:=data;
        ELSIF data<>'{}'::jsonb AND (data-ARRAY['sale','purchase','source_markup'])='{}'::jsonb THEN
            sale:=data->'sale'; cost:=data->'purchase'; markup:=data->'source_markup';
            IF (sale IS NOT NULL AND NOT relay_hosted.valid_text_rates(sale))
                OR (cost IS NOT NULL AND NOT relay_hosted.valid_text_rates(cost)) THEN RETURN 'invalid'; END IF;
        ELSE RETURN 'invalid';
        END IF;
        IF markup IS NOT NULL THEN
            IF jsonb_typeof(markup)<>'object' OR NOT (markup ?& ARRAY['expected_revision','percent'])
                OR (markup-ARRAY['expected_revision','percent'])<>'{}'::jsonb
                OR jsonb_typeof(markup->'expected_revision')<>'string'
                OR markup->>'expected_revision' !~ '^(0|[1-9][0-9]{0,18})$'
                OR (markup->>'expected_revision')::numeric>=9223372036854775807
                OR (markup->'percent'<>'null'::jsonb AND (jsonb_typeof(markup->'percent')<>'string'
                    OR markup->>'percent' !~ '^(0|[1-9][0-9]{0,11})\.[0-9]{12}$')) THEN RETURN 'invalid'; END IF;
            IF NOT EXISTS(SELECT FROM relay_hosted.connection_secret_slots s WHERE s.installation_id=iid
                AND s.connection_id=i.source_id AND s.purpose='provider' AND s.generation IS NOT NULL) THEN RETURN 'inactive'; END IF;
            PERFORM pg_advisory_xact_lock(hashtextextended('text-markup:'||i.source_id::text,0));
            SELECT revision INTO default_rev FROM relay_hosted.latest_text_source_markup WHERE source_id=i.source_id;
            default_rev:=coalesce(default_rev,0);
            IF default_rev<>(markup->>'expected_revision')::bigint THEN RETURN 'conflict'; END IF;
            default_pct:=(markup->>'percent')::numeric;
        END IF;
        mode:='fixed';
    ELSIF act='suspend' THEN
        IF NOT r.enabled THEN RETURN 'conflict'; END IF;
    ELSIF act='admit' THEN
        IF r.admitted THEN RETURN 'conflict'; END IF;
        IF NOT EXISTS(SELECT FROM relay_hosted.current_text_inventory WHERE id=item_id)
            OR relay_hosted.text_inventory_fenced(i.id) THEN RETURN 'inactive'; END IF;
    ELSE
        IF NOT r.admitted THEN RETURN 'invalid'; END IF;
        IF act='review' OR review.inputs IS NOT NULL THEN
            mode:=CASE WHEN act='review' THEN intent->>'mode' ELSE review.mode END;
            IF mode='api_default' THEN
                FOR source IN SELECT DISTINCT t.source_id FROM relay_hosted.text_inventory t
                    WHERE t.scope_id=i.scope_id AND t.model=i.model ORDER BY t.source_id
                LOOP
                    PERFORM pg_advisory_xact_lock(hashtextextended('text-markup:'||source::text,0));
                END LOOP;
            END IF;
            inputs:=relay_hosted.text_price_inputs(i,mode='api_default');
        END IF;
        IF act='review' THEN
            IF mode='model_markup' AND (intent-ARRAY['mode','percent'])='{}'::jsonb AND jsonb_typeof(intent->'percent')='string'
                AND intent->>'percent' ~ '^(0|[1-9][0-9]{0,11})\.[0-9]{12}$' THEN
                pct:=(intent->>'percent')::numeric;
            ELSIF intent IS DISTINCT FROM '{"mode":"api_default"}'::jsonb THEN RETURN 'invalid'; END IF;
            IF inputs IS DISTINCT FROM data->'inputs' THEN RETURN 'review_stale'; END IF;
            IF data->>'problem' IN ('no_proposal','unrepresentable') THEN RETURN data->>'problem'; END IF;
            sale:=data->'rates';
            IF relay_hosted.valid_text_rates(sale) IS DISTINCT FROM true THEN RETURN 'invalid'; END IF;
        ELSE
            draft:=coalesce(review.rates,r.draft);
            IF draft IS NULL THEN RETURN 'invalid'; END IF;
            stamp:=clock_timestamp();
            SELECT count(*)>0,count(v.rate_revision)>0 INTO ready,priced FROM relay_hosted.text_basis_supply(i,true) v
                WHERE least(v.valid_until,v.scope_expires_at)>stamp;
            IF NOT ready THEN RETURN 'inactive'; END IF;
            IF NOT priced THEN RETURN 'purchase_required'; END IF;
            IF review.inputs IS NOT NULL AND review.inputs IS DISTINCT FROM inputs THEN RETURN 'review_stale'; END IF;
            IF r.enabled AND draft=(SELECT relay_hosted.text_rates(t) FROM relay_hosted.text_offers t WHERE t.id=r.last_offer)
                THEN RETURN 'conflict'; END IF;
            IF EXISTS(SELECT FROM relay_hosted.text_model_rules x WHERE x.scope_id=i.scope_id AND x.model=i.model AND x.id<>i.id AND x.enabled)
                THEN RETURN 'conflict'; END IF;
            SELECT * INTO old FROM relay_hosted.text_offers t WHERE t.scope_id=i.scope_id AND t.model=i.model AND t.inventory_id IS NOT NULL
                ORDER BY t.revision DESC LIMIT 1;
            n:=coalesce(old.revision,(SELECT max(t.revision) FROM relay_hosted.text_offers t WHERE t.scope_id=i.scope_id AND t.model=i.model),0)+1;
            SELECT * INTO terms FROM relay_hosted.text_offers WHERE id=coalesce(publication.terms_offer_id,old.id);
            IF FOUND AND ((draft->>'input')::numeric>terms.input_rate OR (draft->>'cached')::numeric>terms.cached_rate
                OR (draft->>'output')::numeric>terms.output_rate) THEN RETURN 'notice_required'; END IF;
            change_terms:=publication.enabled IS DISTINCT FROM true OR (
                terms.input_rate,terms.cached_rate,terms.output_rate,terms.max_input_bytes,terms.max_output_tokens,
                terms.tokens_per_byte,terms.overhead_tokens,terms.close_after_s
            ) IS DISTINCT FROM (
                (draft->>'input')::numeric,(draft->>'cached')::numeric,(draft->>'output')::numeric,i.max_input_bytes,i.max_output_tokens,
                i.tokens_per_byte,i.overhead_tokens,i.close_after_s
            );
        END IF;
    END IF;

    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF cost IS NOT NULL THEN
        n:=coalesce(r.purchase_revision,0)+1;
        INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES(i.id,n,(cost->>'input')::numeric,(cost->>'cached')::numeric,(cost->>'output')::numeric);
        UPDATE relay_hosted.text_model_rules SET purchase_revision=n WHERE id=item_id;
    END IF;
    IF act='suspend' THEN
        UPDATE relay_hosted.text_model_rules SET enabled=false WHERE id=item_id;
    ELSIF act='admit' THEN
        UPDATE relay_hosted.text_model_rules SET admitted=true WHERE id=item_id;
    ELSIF act='publish' THEN
        new_id:=gen_random_uuid();
        INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
            max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s,sale_review_revision)
            VALUES(new_id,i.id,i.scope_id,i.source_id,i.provider_revision,i.base_url,i.model,n,i.max_input_bytes,i.max_output_tokens,
                i.tokens_per_byte,i.overhead_tokens,(draft->>'input')::numeric,(draft->>'cached')::numeric,
                (draft->>'output')::numeric,i.close_after_s,review.revision);
        IF preserve_cache_rates THEN
            -- Keep cache prices on the new offer. Its capabilities still require fresh supplier evidence.
            IF (EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c WHERE c.offer_id=terms.id)
                OR EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates c WHERE c.offer_id=terms.id))
                AND NOT EXISTS(SELECT FROM relay_hosted.text_inventory t WHERE t.id=terms.inventory_id AND t.wire_api=i.wire_api)
            THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model cache terms changed'; END IF;
            INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate,long_rate,default_responses_write)
                SELECT new_id,c.short_rate,c.long_rate,c.default_responses_write
                FROM relay_hosted.text_cache_sale_rates c WHERE c.offer_id=terms.id;
            INSERT INTO relay_hosted.gemini_cache_sale_rates(offer_id,creation_rate,storage_rate)
                SELECT new_id,c.creation_rate,c.storage_rate FROM relay_hosted.gemini_cache_sale_rates c WHERE c.offer_id=terms.id;
        END IF;
        UPDATE relay_hosted.text_model_rules SET enabled=true,last_offer=new_id,
            first_live_revision=CASE WHEN r.enabled THEN r.first_live_revision ELSE n END WHERE id=item_id;
    END IF;
    INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload,at)
        VALUES(op,item_id,ss.user_id,rev,act,intent,stamp);
    IF act='suspend' OR (act='publish' AND change_terms) THEN
        INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,operation_id,recorded_at)
            VALUES(iid,i.model,coalesce(publication.revision,0)+1,coalesce(new_id,r.last_offer),act='publish',op,stamp);
    END IF;
    IF act='suspend' THEN
        PERFORM relay_hosted.publish_model_suspension(i,op,stamp);
    END IF;
    IF default_rev IS NOT NULL THEN
        INSERT INTO relay_hosted.text_source_markups(source_id,revision,percent,operation) VALUES(i.source_id,default_rev+1,default_pct,op);
    END IF;
    IF sale IS NOT NULL THEN
        INSERT INTO relay_hosted.text_sale_reviews(scope_id,model,revision,mode,percent,rates,inputs,operation)
            VALUES(i.scope_id,i.model,coalesce(review.revision,0)+1,mode,pct,sale,inputs,op);
    END IF;
    UPDATE relay_hosted.text_model_rules x SET revision=x.revision+1
        WHERE x.id=item_id OR (sale IS NOT NULL AND x.scope_id=i.scope_id AND x.model=i.model);
    RETURN 'applied';
END $$;

DROP FUNCTION relay_hosted.change_text_supply_policy(text,bytea,uuid,uuid,bigint,text,uuid[],bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_text_supply_policy(origin text,tag bytea,item uuid,op uuid,rev bigint,
    primary_kind text,backup uuid[])
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; i relay_hosted.text_inventory; o relay_hosted.text_offers;
    prior relay_hosted.text_supply_policies; desired uuid[]; stamp timestamptz;
BEGIN
    IF item IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR rev IS NULL OR rev NOT BETWEEN 0 AND 9223372036854775806
        OR primary_kind IS NULL OR primary_kind NOT IN ('api','subscription') OR backup IS NULL
        OR cardinality(backup)>128 OR array_ndims(backup)>1 OR array_position(backup,NULL::uuid) IS NOT NULL
        OR (primary_kind='api' AND cardinality(backup)<>0) THEN RETURN 'invalid'; END IF;
    SELECT ARRAY(SELECT DISTINCT id FROM unnest(backup) a(id) ORDER BY id) INTO desired;
    IF cardinality(desired)<>cardinality(backup) THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT t.* INTO i FROM relay_hosted.text_inventory t
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=t.scope_id AND s.mode='qualification'
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin AND t.id=item;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-supply-operation:'||op::text,0));
    SELECT t.* INTO o FROM relay_hosted.text_offers t JOIN relay_hosted.text_model_rules r ON r.last_offer=t.id
        WHERE (r.scope_id,r.model)=(i.scope_id,i.model) AND r.enabled FOR SHARE OF r;
    PERFORM pg_advisory_xact_lock(relay_hosted.text_supply_lock_key(i.scope_id,i.model));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.text_supply_policies p WHERE p.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.scope_id,prior.model,prior.revision,prior.actor,prior.primary_kind,prior.backup_sources)
        =(i.scope_id,i.model,rev+1,ss.user_id,primary_kind,desired) THEN 'applied' ELSE 'conflict' END; END IF;
    prior:=relay_hosted.current_text_supply_policy(i.scope_id,i.model);
    IF rev<>coalesce(prior.revision,0) THEN RETURN 'conflict'; END IF;
    -- Reducing consent remains possible after qualification expires.
    IF primary_kind='subscription'
        AND (prior.primary_kind IS DISTINCT FROM 'subscription' OR NOT (desired<@prior.backup_sources)) THEN
        IF relay_hosted.text_offer_has_subscription(o.id,clock_timestamp()) IS NOT TRUE
            THEN RETURN 'subscription_unqualified'; END IF;
        IF EXISTS(SELECT FROM unnest(desired) ids(id) WHERE NOT EXISTS(
            SELECT FROM relay_hosted.text_offer_supply(o) a WHERE a.source_id=ids.id))
            THEN RETURN 'backup_unavailable'; END IF;
    END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    INSERT INTO relay_hosted.text_supply_policies(scope_id,model,revision,primary_kind,backup_sources,operation_id,actor,changed_at)
        VALUES(i.scope_id,i.model,rev+1,primary_kind,desired,op,ss.user_id,stamp);
    RETURN 'applied';
END $$;

DROP FUNCTION relay_hosted.change_model_publication_plan(text,bytea,uuid,text,bigint,text,uuid,bigint,jsonb,text,uuid,bigint,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_model_publication_plan(origin text, tag bytea, op uuid, model_id text, expected bigint,
    act text, planned uuid, time_s bigint, prices jsonb, explanation text, scope_ref uuid, sale_rev bigint, receipt_only boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; ss relay_hosted.admin_sessions; p relay_hosted.text_publication_plans;
    head relay_hosted.text_publication_revisions; terms relay_hosted.text_offers; basis relay_hosted.text_inventory;
    review relay_hosted.text_sale_reviews; effective timestamptz; source uuid;
    scope_until timestamptz; stamp timestamptz; audience uuid[];
BEGIN
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR model_id IS NULL OR model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        OR act IS NULL OR act NOT IN ('price','withdraw','cancel') OR receipt_only IS NULL THEN RETURN 'invalid'; END IF;
    IF act='cancel' THEN
        IF planned IS NULL OR planned=op OR time_s IS NOT NULL OR prices IS NOT NULL OR explanation IS NOT NULL
            OR scope_ref IS NOT NULL OR sale_rev IS NOT NULL THEN RETURN 'invalid'; END IF;
    ELSE
        IF planned IS NOT NULL OR time_s IS NULL OR time_s NOT BETWEEN 1 AND 253402300799
            OR scope_ref IS NULL OR scope_ref='00000000-0000-0000-0000-000000000000'
            OR explanation IS NULL OR char_length(explanation) NOT BETWEEN 1 AND 160 OR explanation<>btrim(explanation)
            OR explanation ~ '[[:cntrl:]]'
            OR (act='price' AND (relay_hosted.valid_text_rates(prices) IS DISTINCT FROM true OR sale_rev IS NULL OR sale_rev<1))
            OR (act='withdraw' AND (prices IS NOT NULL OR sale_rev IS NOT NULL)) THEN RETURN 'invalid'; END IF;
        effective:=to_timestamp(time_s);
    END IF;

    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h ON h.id=s.installation_id
        WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-publication-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO p FROM relay_hosted.text_publication_plans x WHERE x.id=op OR x.cancel_operation=op;
    IF FOUND THEN
        IF (p.installation_id,p.model,p.basis_revision)<>(ctl.installation_id,model_id,expected) THEN RETURN 'conflict'; END IF;
        IF act='cancel' THEN
            RETURN CASE WHEN (p.id,p.cancel_operation,p.cancelled_by)=(planned,op,ss.user_id)
                THEN 'applied' ELSE 'conflict' END;
        END IF;
        RETURN CASE WHEN (p.id,p.actor_id,p.effective_at,p.reason,p.scope_id)=(op,ss.user_id,effective,explanation,scope_ref)
            AND (p.rates,p.sale_review_revision) IS NOT DISTINCT FROM (prices,sale_rev) THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF receipt_only THEN RETURN 'not_applied'; END IF;
    IF act='price' THEN PERFORM pg_advisory_xact_lock_shared(98653249,1); END IF;
    PERFORM relay_hosted.lock_model_publication_plan(ctl,model_id);
    SELECT * INTO p FROM relay_hosted.text_publication_plans x
        WHERE (x.installation_id,x.model)=(ctl.installation_id,model_id) AND x.resolution IS NULL;
    SELECT * INTO head FROM relay_hosted.text_publication_revisions x
        WHERE (x.installation_id,x.model)=(ctl.installation_id,model_id) ORDER BY x.revision DESC LIMIT 1;
    IF head.revision IS DISTINCT FROM expected THEN RETURN 'conflict'; END IF;

    IF act='cancel' THEN
        IF p.id IS DISTINCT FROM planned THEN RETURN 'conflict'; END IF;
        IF p.effective_at<=clock_timestamp() THEN RETURN 'due'; END IF;
    ELSE
        IF p.id IS NOT NULL THEN RETURN 'plan_pending'; END IF;
        IF ctl.mode<>'qualification' OR ctl.qualification_scope_ref IS DISTINCT FROM scope_ref OR (act='withdraw' AND NOT head.enabled)
            THEN RETURN 'inactive'; END IF;
        SELECT q.expires_at INTO STRICT scope_until FROM relay_hosted.configuration_revisions q WHERE q.id=scope_ref;
        IF scope_until<=clock_timestamp() THEN RETURN 'inactive'; END IF;
        IF act='price' THEN
            SELECT * INTO STRICT terms FROM relay_hosted.text_offers WHERE id=head.terms_offer_id;
            SELECT * INTO STRICT basis FROM relay_hosted.text_inventory WHERE id=terms.inventory_id;
            basis.scope_id:=scope_ref;
            SELECT * INTO review FROM relay_hosted.latest_text_sale_review v WHERE (v.scope_id,v.model)=(scope_ref,model_id);
            IF (review.revision,review.rates) IS DISTINCT FROM (sale_rev,prices) THEN RETURN 'review_stale'; END IF;
            IF review.mode='api_default' THEN
                FOR source IN SELECT DISTINCT t.source_id FROM relay_hosted.text_inventory t
                    WHERE (t.scope_id,t.model)=(scope_ref,model_id) ORDER BY t.source_id
                LOOP
                    PERFORM pg_advisory_xact_lock(hashtextextended('text-markup:'||source::text,0));
                END LOOP;
            END IF;
            IF review.inputs IS NOT NULL AND review.inputs IS DISTINCT FROM
                relay_hosted.text_price_inputs(basis,review.mode='api_default') THEN RETURN 'review_stale'; END IF;
            IF NOT ((prices->>'input')::numeric>terms.input_rate OR (prices->>'cached')::numeric>terms.cached_rate
                OR (prices->>'output')::numeric>terms.output_rate) THEN RETURN 'invalid'; END IF;
            IF ceil((terms.max_input_bytes::numeric*terms.tokens_per_byte+terms.overhead_tokens)
                *greatest((prices->>'input')::numeric,(prices->>'cached')::numeric)
                +terms.max_output_tokens*(prices->>'output')::numeric)>9223372036854775807 THEN RETURN 'invalid'; END IF;
            IF NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(basis,true) b
                WHERE b.rate_revision IS NOT NULL AND least(b.valid_until,b.scope_expires_at)>clock_timestamp())
                THEN RETURN 'inactive'; END IF;
        END IF;
        IF effective<clock_timestamp()+interval '24 hours' THEN RETURN 'notice_period'; END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication-plan-capacity',0));
        IF (SELECT count(*) FROM relay_hosted.text_publication_plans x
            WHERE x.installation_id=ctl.installation_id AND x.resolution IS NULL)>=32 THEN RETURN 'capacity'; END IF;
    END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF act='cancel' THEN
        IF p.effective_at<=stamp THEN RETURN 'due'; END IF;
        UPDATE relay_hosted.text_publication_plans SET resolution='cancelled',resolved_at=stamp,cancel_operation=op,
            cancelled_by=ss.user_id WHERE id=p.id;
        PERFORM relay_hosted.publish_plan_notice(p,'cancelled',stamp);
    ELSE
        IF scope_until<=stamp THEN RETURN 'inactive'; END IF;
        IF effective<stamp+interval '24 hours' THEN RETURN 'notice_period'; END IF;
        IF act='price' AND NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(basis,true) b WHERE b.rate_revision IS NOT NULL
            AND least(b.valid_until,b.scope_expires_at)>stamp) THEN RETURN 'inactive'; END IF;
        SELECT coalesce(array_agg(w.id ORDER BY w.id),'{}') INTO audience
        FROM relay_hosted.qualification_subjects q
        JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
        JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
        JOIN relay_hosted.users u ON u.id=w.owner_user_id
        JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(r.provider_id,q.subject_digest,u.id)
        WHERE q.scope_id=ctl.qualification_scope_ref AND u.disabled_at IS NULL AND e.revoked_at IS NULL;
        INSERT INTO relay_hosted.text_publication_plans(id,installation_id,model,basis_revision,scope_id,rates,sale_review_revision,reason,
            actor_id,announced_at,effective_at,audience)
        VALUES(op,ctl.installation_id,model_id,expected,scope_ref,prices,sale_rev,explanation,
            ss.user_id,stamp,effective,audience) RETURNING * INTO p;
        PERFORM relay_hosted.publish_plan_notice(p,'announced',stamp);
    END IF;
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.change_text_supply_policy(text,bytea,uuid,uuid,bigint,text,uuid[]),
    relay_hosted.change_model_publication_plan(text,bytea,uuid,text,bigint,text,uuid,bigint,jsonb,text,uuid,bigint,boolean)
    FROM PUBLIC;
