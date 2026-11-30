ALTER TABLE relay_hosted.service_notices
    ADD COLUMN suspension_operation uuid UNIQUE REFERENCES relay_hosted.text_rule_changes(operation),
    ADD COLUMN suspended_model text COLLATE "C",
    ADD CHECK ((suspension_operation IS NULL)=(suspended_model IS NULL)),
    ADD CHECK (suspended_model IS NULL OR (published_at IS NOT NULL
        AND suspended_model ~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'));

CREATE FUNCTION relay_hosted.publish_model_suspension(i relay_hosted.text_inventory, op uuid, stamp timestamptz)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE audience uuid[]; notice uuid;
BEGIN
    -- The rule writer pins the service scope. Snapshot recipients without
    -- locking customer authorization after the signer/rule locks.
    SELECT array_agg(w.id ORDER BY w.id) INTO audience
    FROM relay_hosted.qualification_subjects q
    JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
    JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
    JOIN relay_hosted.users u ON u.id=w.owner_user_id
    JOIN relay_hosted.external_identities e ON e.provider_id=r.provider_id
        AND e.subject_digest=q.subject_digest AND e.user_id=u.id
    WHERE q.scope_id=i.scope_id AND r.expires_at>stamp AND u.disabled_at IS NULL AND e.revoked_at IS NULL;
    IF audience IS NULL THEN RETURN; END IF;

    -- Keep a separate bounded history so full manual notices cannot prevent
    -- a suspension. The immutable rule receipt outlives inbox retention.
    PERFORM pg_advisory_xact_lock(hashtextextended('model-suspension-notices',0));
    INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at,published_at,expires_at,
        scope_id,recipient_count,suspension_operation,suspended_model)
    VALUES(gen_random_uuid(),1,'Model suspended',format('New requests for %s were paused.',i.model),stamp,
        stamp,stamp+interval '720 hours',i.scope_id,cardinality(audience),op,i.model) RETURNING id INTO notice;
    INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
        SELECT notice,w.id,w.owner_user_id FROM relay_hosted.workspaces w WHERE w.id=ANY(audience) ORDER BY w.id;
    DELETE FROM relay_hosted.service_notices WHERE id IN (
        SELECT id FROM relay_hosted.service_notices WHERE suspension_operation IS NOT NULL
        ORDER BY published_at DESC,id DESC OFFSET 32);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.publish_model_suspension(relay_hosted.text_inventory,uuid,timestamptz)
    FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.change_text_rule(origin text,tag bytea,item_id uuid,op uuid,rev bigint,act text,data jsonb,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; r relay_hosted.text_model_rules; i relay_hosted.text_inventory;
    prior relay_hosted.text_rule_changes; old relay_hosted.text_offers; review relay_hosted.text_sale_reviews;
    new_id uuid; n bigint; mode text; sale jsonb; cost jsonb; draft jsonb; inputs jsonb; intent jsonb;
    markup jsonb; pct numeric; default_pct numeric; default_rev bigint; source uuid; lifecycle relay_hosted.source_serving;
    ready boolean; priced boolean; proof_result text; confirmed uuid; stamp timestamptz;
BEGIN
    IF item_id IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR rev IS NULL OR rev NOT BETWEEN 0 AND 9223372036854775806
        OR act IS NULL OR act NOT IN ('save','review','admit','publish','suspend') OR data IS NULL
        OR (act IN ('admit','publish') AND data<>'{}'::jsonb)
        OR (act IN ('save','review') AND proof_credential IS NOT NULL) THEN RETURN 'invalid'; END IF;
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
    SELECT * INTO lifecycle FROM relay_hosted.source_serving s WHERE (s.installation_id,s.source_id)=(iid,i.source_id);
    -- An old anchor still owns its published offer, but cannot be reused as a
    -- purchase-rate editor or as permission to readmit the retired binding.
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
                -- Defaults may be edited through another model of the same source.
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
            IF FOUND AND ((draft->>'input')::numeric>old.input_rate OR (draft->>'cached')::numeric>old.cached_rate
                OR (draft->>'output')::numeric>old.output_rate) THEN RETURN 'notice_required'; END IF;
            n:=coalesce(old.revision,(SELECT max(t.revision) FROM relay_hosted.text_offers t WHERE t.scope_id=i.scope_id AND t.model=i.model),0)+1;
        END IF;
    END IF;

    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF act IN ('admit','publish','suspend') THEN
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
        UPDATE relay_hosted.text_model_rules SET enabled=true,last_offer=new_id,
            first_live_revision=CASE WHEN r.enabled THEN r.first_live_revision ELSE n END WHERE id=item_id;
    END IF;
    INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload,at,confirmed_by_passkey_id)
        VALUES(op,item_id,ss.user_id,rev,act,intent,stamp,confirmed);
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

CREATE OR REPLACE FUNCTION relay_hosted.change_service_notice(origin text,tag bytea,nid uuid,op uuid,expected integer,
    verb text,heading text,body text,proof_credential bytea,proof_revision bigint,proof_counter bigint,
    proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; ss relay_hosted.admin_sessions; stamp timestamptz;
    prior relay_hosted.service_notice_operations; note relay_hosted.service_notices; digest bytea;
    audience uuid[]; scope_until timestamptz; proof_result text; confirmer uuid;
BEGIN
    IF nid IS NULL OR nid='00000000-0000-0000-0000-000000000000' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected NOT BETWEEN 0 AND 2147483646 OR verb IS NULL
        OR (verb='save' AND (heading IS NULL OR body IS NULL OR char_length(heading) NOT BETWEEN 1 AND 120
            OR char_length(body) NOT BETWEEN 1 AND 4000 OR btrim(heading)='' OR btrim(body)=''))
        OR (verb<>'save' AND (verb NOT IN ('publish','discard') OR expected=0 OR heading IS NOT NULL OR body IS NOT NULL))
        OR (verb<>'publish' AND proof_credential IS NOT NULL) THEN RETURN 'invalid'; END IF;
    IF (relay_hosted.owner_passkey_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;

    -- Match customer scope changes and owner recovery before freezing the
    -- bounded audience. The passkey wait happens outside this transaction.
    SELECT s.* INTO ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.singleton AND i.public_origin=origin AND i.setup_state='claimed'
            AND s.restore_operation IS NULL FOR UPDATE OF i,s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;

    stamp:=clock_timestamp();
    digest:=sha256(convert_to(jsonb_build_array(heading,body)::text,'UTF8'));
    SELECT * INTO prior FROM relay_hosted.service_notice_operations h WHERE h.operation_id=op;
    IF FOUND THEN
        RETURN CASE WHEN (prior.actor_id,prior.notice_id,prior.action,prior.expected_revision,prior.content_digest)
            =(ss.user_id,nid,verb,expected,digest) THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF (SELECT count(*) FROM relay_hosted.service_notice_operations)>=2048 THEN RETURN 'capacity'; END IF;
    SELECT * INTO note FROM relay_hosted.service_notices n WHERE n.id=nid FOR UPDATE;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF expected=0 AND NOT FOUND THEN
        -- A discarded draft cannot be replaced under an outstanding challenge
        -- for the same ID and revision. Its receipt outlives every ceremony.
        IF EXISTS(SELECT FROM relay_hosted.service_notice_operations h WHERE h.notice_id=nid) THEN RETURN 'conflict'; END IF;
        IF (SELECT count(*) FROM relay_hosted.service_notices WHERE published_at IS NULL)>=16 THEN RETURN 'capacity'; END IF;
        INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at)
            VALUES(nid,1,heading,body,stamp);
    ELSIF NOT FOUND OR note.published_at IS NOT NULL OR note.revision<>expected THEN
        RETURN 'conflict';
    ELSIF verb='save' THEN
        UPDATE relay_hosted.service_notices SET title=heading,message=body,revision=expected+1,updated_at=stamp WHERE id=nid;
    ELSIF verb='discard' THEN
        DELETE FROM relay_hosted.service_notices WHERE id=nid;
    ELSE
        IF (SELECT count(*) FROM relay_hosted.service_notices WHERE expires_at>stamp AND suspension_operation IS NULL)>=32
            THEN RETURN 'capacity'; END IF;
        IF ctl.mode<>'qualification' THEN RETURN 'no_audience'; END IF;
        SELECT expires_at INTO scope_until FROM relay_hosted.configuration_revisions WHERE id=ctl.qualification_scope_ref FOR SHARE;
        IF scope_until IS NULL OR scope_until<=stamp THEN RETURN 'no_audience'; END IF;
        SELECT array_agg(eligible.id) INTO audience FROM (
            SELECT w.id FROM relay_hosted.qualification_subjects q
            JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
            JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
            JOIN relay_hosted.users u ON u.id=w.owner_user_id
            JOIN relay_hosted.external_identities e ON e.provider_id=r.provider_id
              AND e.subject_digest=q.subject_digest AND e.user_id=u.id
            WHERE q.scope_id=ctl.qualification_scope_ref AND u.disabled_at IS NULL AND e.revoked_at IS NULL
            ORDER BY w.id FOR SHARE OF w,u,e
        ) eligible;
        IF audience IS NULL THEN RETURN 'no_audience'; END IF;
        stamp:=clock_timestamp();
        IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
        IF scope_until<=stamp THEN RETURN 'no_audience'; END IF;
        IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
        SELECT outcome,confirmed.confirmer,verified_at INTO proof_result,confirmer,stamp
            FROM relay_hosted.confirm_owner_payment(ss,proof_credential,proof_revision,proof_counter,
                proof_backup,proof_eligible,proof_deadline_ms) confirmed;
        IF proof_result<>'verified' THEN RETURN proof_result; END IF;
        IF scope_until<=stamp THEN RETURN 'no_audience'; END IF;

        INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
            SELECT nid,w.id,w.owner_user_id FROM relay_hosted.workspaces w WHERE w.id=ANY(audience) ORDER BY w.id;
        UPDATE relay_hosted.service_notices SET revision=expected+1,updated_at=stamp,published_at=stamp,
            expires_at=stamp+interval '720 hours',scope_id=ctl.qualification_scope_ref,
            recipient_count=cardinality(audience) WHERE id=nid;
    END IF;
    INSERT INTO relay_hosted.service_notice_operations(
        operation_id,actor_id,notice_id,action,expected_revision,content_digest,applied_at,confirmed_by_passkey_id)
        VALUES(op,ss.user_id,nid,verb,expected,digest,stamp,confirmer);
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_service_notices(origin text,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',n.id,'revision',n.revision,'title',n.title,'message',n.message,
        'published_at_ms',floor(extract(epoch FROM n.published_at)*1000)::bigint,'recipient_count',n.recipient_count)
        || CASE WHEN n.suspended_model IS NOT NULL THEN jsonb_build_object('suspended_model',n.suspended_model) ELSE '{}'::jsonb END
        ORDER BY n.published_at IS NOT NULL,n.updated_at DESC,n.id)
        FROM relay_hosted.service_notices n WHERE n.expires_at IS NULL OR n.expires_at>statement_timestamp()),'[]'));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_service_notices(origin text,provider uuid,binding bytea,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,tag) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',n.id,'title',n.title,'message',n.message,'read',inbox.read_at IS NOT NULL,
        'published_at_ms',floor(extract(epoch FROM n.published_at)*1000)::bigint)
        || CASE WHEN n.suspended_model IS NOT NULL THEN jsonb_build_object('suspended_model',n.suspended_model) ELSE '{}'::jsonb END
        ORDER BY n.published_at DESC,n.id)
        FROM relay_hosted.customer_sessions sess JOIN relay_hosted.service_notice_inbox inbox
            ON inbox.workspace_id=space AND inbox.user_id=sess.user_id
        JOIN relay_hosted.service_notices n ON n.id=inbox.notice_id AND n.scope_id=sess.scope_id
        WHERE sess.verifier=tag AND n.expires_at>clock_timestamp()),'[]'));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.read_service_notices(origin text,provider uuid,binding bytea,tag bytea,ids uuid[])
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid; matched integer; stamp timestamptz;
BEGIN
    IF cardinality(ids) NOT BETWEEN 1 AND 64 OR array_position(ids,NULL) IS NOT NULL THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.singleton AND i.public_origin=origin FOR SHARE OF s;
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,tag) a;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp := clock_timestamp();
    SELECT count(*) INTO matched FROM (
        SELECT inbox.notice_id FROM relay_hosted.customer_sessions sess JOIN relay_hosted.service_notice_inbox inbox
            ON inbox.workspace_id=space AND inbox.user_id=sess.user_id
        JOIN relay_hosted.service_notices n ON n.id=inbox.notice_id AND n.scope_id=sess.scope_id
        WHERE sess.verifier=tag AND n.expires_at>stamp AND n.id=ANY(ids)
        ORDER BY inbox.notice_id FOR UPDATE OF inbox
    ) own;
    IF matched<>cardinality(ids) THEN RETURN 'missing'; END IF;
    UPDATE relay_hosted.service_notice_inbox SET read_at=stamp
        WHERE workspace_id=space AND notice_id=ANY(ids) AND read_at IS NULL;
    RETURN 'applied';
END $$;
