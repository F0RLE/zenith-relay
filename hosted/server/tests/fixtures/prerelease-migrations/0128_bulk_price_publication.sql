-- A verified batch uses the same rule checks and audit writes as a single publication.
CREATE FUNCTION relay_hosted.change_text_rule_internal(origin text,tag bytea,item_id uuid,op uuid,rev bigint,act text,data jsonb,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint,batch_confirmer uuid)
RETURNS text LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; r relay_hosted.text_model_rules; i relay_hosted.text_inventory;
    prior relay_hosted.text_rule_changes; old relay_hosted.text_offers; review relay_hosted.text_sale_reviews;
    publication relay_hosted.text_publication_revisions; terms relay_hosted.text_offers; change_terms boolean;
    new_id uuid; n bigint; mode text; sale jsonb; cost jsonb; draft jsonb; inputs jsonb; intent jsonb;
    markup jsonb; pct numeric; default_pct numeric; default_rev bigint; source uuid; lifecycle relay_hosted.source_serving;
    ready boolean; priced boolean; proof_result text; confirmed uuid; stamp timestamptz;
BEGIN
    IF item_id IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR rev IS NULL OR rev NOT BETWEEN 0 AND 9223372036854775806
        OR act IS NULL OR act NOT IN ('save','review','admit','publish','suspend') OR data IS NULL
        OR (act IN ('admit','publish') AND data<>'{}'::jsonb)
        OR (act IN ('save','review') AND proof_credential IS NOT NULL)
        OR (batch_confirmer IS NOT NULL AND (act<>'publish' OR proof_credential IS NOT NULL)) THEN RETURN 'invalid'; END IF;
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
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true
        THEN RETURN 'passkey_changed'; END IF;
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
    -- An old live anchor cannot be reused as a supplier editor or readmitted.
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
    IF batch_confirmer IS NOT NULL THEN
        confirmed:=batch_confirmer;
    ELSIF act IN ('admit','publish','suspend') THEN
        IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
        SELECT outcome,confirmer,verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
            ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms);
        IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    END IF;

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
        IF batch_confirmer IS NOT NULL THEN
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
    INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload,at,confirmed_by_passkey_id)
        VALUES(op,item_id,ss.user_id,rev,act,intent,stamp,confirmed);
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

REVOKE ALL ON FUNCTION relay_hosted.change_text_rule_internal(
    text,bytea,uuid,uuid,bigint,text,jsonb,bytea,bigint,bigint,boolean,boolean,bigint,uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.change_text_rule(origin text,tag bytea,item_id uuid,op uuid,rev bigint,act text,data jsonb,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint)
RETURNS text LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT relay_hosted.change_text_rule_internal($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,NULL)
$$;

CREATE FUNCTION relay_hosted.publish_text_price_batch(origin text,tag bytea,batch jsonb,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; ctl relay_hosted.service_control; target record; model_id text; rev bigint;
    confirmed uuid; result text; latest bigint; guarded integer; applied integer:=0; first_expiry bigint;
BEGIN
    IF jsonb_typeof(batch) IS DISTINCT FROM 'array' THEN RETURN 'invalid'; END IF;
    IF jsonb_array_length(batch) NOT BETWEEN 1 AND 128 THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    IF relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'passkey_changed'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' THEN RETURN 'conflict'; END IF;
    -- Take the vault and scoped publication locks in the lifecycle order.
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    guarded:=0;
    FOR model_id IN SELECT DISTINCT i.model COLLATE "C" AS model FROM jsonb_to_recordset(batch) AS b(item uuid)
        JOIN relay_hosted.text_inventory i ON (i.id,i.scope_id)=(b.item,ctl.qualification_scope_ref) ORDER BY model
    LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||ctl.qualification_scope_ref::text||':'||model_id,0));
        guarded:=guarded+1;
    END LOOP;
    IF guarded<>jsonb_array_length(batch) THEN RETURN 'conflict'; END IF;

    SELECT p.outcome,p.confirmer INTO result,confirmed FROM relay_hosted.confirm_owner_payment(
        ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms) p;
    IF result<>'verified' THEN RETURN result; END IF;
    FOR target IN SELECT i.model,i.id,b.revision,b.rates,b.head_revision,b.save_before_publish,b.expires_at_s
        FROM jsonb_to_recordset(batch) AS b(item uuid,revision bigint,rates jsonb,head_revision bigint,save_before_publish boolean,expires_at_s bigint)
        JOIN relay_hosted.text_inventory i ON (i.id,i.scope_id)=(b.item,ctl.qualification_scope_ref) ORDER BY i.model COLLATE "C"
    LOOP
        SELECT max(p.revision) INTO latest FROM relay_hosted.text_publication_revisions p
            WHERE (p.installation_id,p.model)=(ctl.installation_id,target.model);
        IF latest IS DISTINCT FROM target.head_revision
            OR target.revision IS NULL OR target.revision NOT BETWEEN 0 AND 9223372036854775805
            OR target.save_before_publish IS NULL OR target.expires_at_s IS NULL
            OR target.expires_at_s<=extract(epoch FROM clock_timestamp())
            OR relay_hosted.valid_text_rates(target.rates) IS DISTINCT FROM true
            OR EXISTS(SELECT FROM relay_hosted.text_publication_plans p WHERE
                (p.installation_id,p.model)=(ctl.installation_id,target.model) AND p.resolution IS NULL)
        THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model price batch changed'; END IF;
        first_expiry:=least(first_expiry,target.expires_at_s);
        rev:=target.revision;
        IF target.save_before_publish THEN
            result:=relay_hosted.change_text_rule_internal(origin,tag,target.id,gen_random_uuid(),rev,'save',target.rates,
                NULL,NULL,NULL,NULL,NULL,NULL,NULL);
            IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model price batch changed'; END IF;
            rev:=rev+1;
        ELSIF NOT EXISTS(SELECT FROM relay_hosted.text_model_rules r
            LEFT JOIN relay_hosted.latest_text_sale_review q ON (q.scope_id,q.model)=(r.scope_id,r.model)
            WHERE r.id=target.id AND coalesce(q.mode,'fixed')='fixed'
                AND coalesce(q.rates,r.draft)=target.rates)
        THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model price batch changed'; END IF;
        result:=relay_hosted.change_text_rule_internal(origin,tag,target.id,gen_random_uuid(),rev,'publish','{}',
            NULL,NULL,NULL,NULL,NULL,NULL,confirmed);
        IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model price batch changed'; END IF;
        applied:=applied+1;
    END LOOP;
    IF applied<>guarded OR first_expiry<=extract(epoch FROM clock_timestamp())
        THEN RAISE EXCEPTION USING ERRCODE='RH006', MESSAGE='model price batch changed'; END IF;
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.publish_text_price_batch(
    text,bytea,jsonb,bytea,bigint,bigint,boolean,boolean,bigint) FROM PUBLIC;
