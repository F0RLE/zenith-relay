-- An announcement belongs to a commercial revision. Tester access and route
-- evidence can expire without cancelling the owner's approved change.
CREATE TABLE relay_hosted.text_publication_plans (
    id uuid PRIMARY KEY,
    installation_id uuid NOT NULL,
    model text COLLATE "C" NOT NULL,
    basis_revision bigint NOT NULL,
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions,
    rates jsonb CHECK (rates IS NULL OR relay_hosted.valid_text_rates(rates)),
    sale_review_revision bigint,
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 1 AND 160 AND reason=btrim(reason) AND reason !~ '[[:cntrl:]]'),
    actor_id uuid NOT NULL REFERENCES relay_hosted.users,
    confirmer uuid NOT NULL REFERENCES relay_hosted.admin_credentials(passkey_id),
    announced_at timestamptz NOT NULL,
    effective_at timestamptz NOT NULL,
    audience uuid[] NOT NULL CHECK (cardinality(audience)<=16 AND array_position(audience,NULL) IS NULL),
    resolution text CHECK (resolution IN ('applied','cancelled','superseded')),
    resolved_at timestamptz,
    cancel_operation uuid UNIQUE,
    cancelled_by uuid REFERENCES relay_hosted.users,
    cancel_confirmer uuid REFERENCES relay_hosted.admin_credentials(passkey_id),
    FOREIGN KEY (installation_id,model,basis_revision)
        REFERENCES relay_hosted.text_publication_revisions(installation_id,model,revision),
    FOREIGN KEY (scope_id,model,sale_review_revision) REFERENCES relay_hosted.text_sale_reviews,
    CHECK ((rates IS NULL)=(sale_review_revision IS NULL)),
    CHECK (effective_at>=announced_at+interval '24 hours'),
    CHECK ((resolution IS NULL)=(resolved_at IS NULL)),
    CHECK (resolution IS DISTINCT FROM 'applied' OR resolved_at>=effective_at),
    CHECK ((resolution IS NOT DISTINCT FROM 'cancelled')=(cancel_operation IS NOT NULL)
        AND (cancel_operation IS NULL)=(cancelled_by IS NULL)
        AND (cancel_operation IS NULL)=(cancel_confirmer IS NULL))
);
CREATE UNIQUE INDEX one_open_text_publication_plan ON relay_hosted.text_publication_plans(installation_id,model)
    WHERE resolution IS NULL;
CREATE INDEX due_text_publications ON relay_hosted.text_publication_plans(installation_id,effective_at,id)
    WHERE resolution IS NULL;
ALTER TABLE relay_hosted.text_publication_revisions
    ADD COLUMN plan_id uuid UNIQUE REFERENCES relay_hosted.text_publication_plans;
ALTER TABLE relay_hosted.service_notices
    ADD COLUMN publication_plan_id uuid REFERENCES relay_hosted.text_publication_plans,
    ADD COLUMN publication_event text CHECK (publication_event IN ('announced','cancelled','superseded')),
    ADD UNIQUE (publication_plan_id,publication_event),
    ADD CHECK ((publication_plan_id IS NULL)=(publication_event IS NULL)
        AND (publication_plan_id IS NULL OR (suspension_operation IS NULL AND published_at IS NOT NULL)));

CREATE FUNCTION relay_hosted.trim_model_notices()
RETURNS void LANGUAGE sql SET search_path=pg_catalog AS $$
    DELETE FROM relay_hosted.service_notices WHERE id IN (
        SELECT n.id FROM relay_hosted.service_notices n
        LEFT JOIN relay_hosted.text_publication_plans p ON p.id=n.publication_plan_id
        WHERE n.suspension_operation IS NOT NULL OR (p.id IS NOT NULL AND p.resolution IS NOT NULL)
        ORDER BY n.published_at DESC,n.id DESC OFFSET 32)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.publish_model_suspension(i relay_hosted.text_inventory, op uuid, stamp timestamptz)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE audience uuid[]; notice uuid;
BEGIN
    SELECT array_agg(w.id ORDER BY w.id) INTO audience
    FROM relay_hosted.qualification_subjects q
    JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
    JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
    JOIN relay_hosted.users u ON u.id=w.owner_user_id
    JOIN relay_hosted.external_identities e ON e.provider_id=r.provider_id
        AND e.subject_digest=q.subject_digest AND e.user_id=u.id
    WHERE q.scope_id=i.scope_id AND r.expires_at>stamp AND u.disabled_at IS NULL AND e.revoked_at IS NULL;
    IF audience IS NULL THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('model-suspension-notices',0));
    INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at,published_at,expires_at,
        scope_id,recipient_count,suspension_operation,suspended_model)
    VALUES(gen_random_uuid(),1,'Model suspended',format('New requests for %s were paused.',i.model),stamp,
        stamp,stamp+interval '720 hours',i.scope_id,cardinality(audience),op,i.model) RETURNING id INTO notice;
    INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
        SELECT notice,w.id,w.owner_user_id FROM relay_hosted.workspaces w WHERE w.id=ANY(audience) ORDER BY w.id;
    PERFORM relay_hosted.trim_model_notices();
END $$;

CREATE FUNCTION relay_hosted.publish_plan_notice(p relay_hosted.text_publication_plans, event text, stamp timestamptz)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE notice uuid; title text; body text; effective text;
BEGIN
    IF cardinality(p.audience)=0 THEN RETURN; END IF;
    effective:=to_char(p.effective_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||' UTC';
    IF event='announced' AND p.rates IS NOT NULL THEN
        title:='Model price change';
        body:=format('%s: starting %s, rates per million tokens in USD are %s input, %s cached input and %s output.',
            p.model,effective,trim_scale((p.rates->>'input')::numeric),
            trim_scale((p.rates->>'cached')::numeric),trim_scale((p.rates->>'output')::numeric));
    ELSIF event='announced' THEN
        title:='Scheduled model removal';
        body:=format('%s will stop accepting requests on %s.',p.model,effective);
    ELSE
        title:='Scheduled model change cancelled';
        body:=format('The change for %s scheduled for %s will not take effect.',p.model,effective);
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('model-suspension-notices',0));
    IF event<>'announced' THEN
        DELETE FROM relay_hosted.service_notices WHERE publication_plan_id=p.id AND publication_event='announced';
    END IF;
    INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at,published_at,expires_at,scope_id,
        recipient_count,publication_plan_id,publication_event)
    VALUES(gen_random_uuid(),1,title,body,stamp,stamp,
        CASE WHEN event='announced' THEN p.effective_at ELSE stamp END+interval '720 hours',p.scope_id,
        cardinality(p.audience),p.id,event) ON CONFLICT (publication_plan_id,publication_event) DO NOTHING RETURNING id INTO notice;
    IF notice IS NULL THEN RETURN; END IF;
    INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
        SELECT notice,w.id,w.owner_user_id FROM relay_hosted.workspaces w WHERE w.id=ANY(p.audience) ORDER BY w.id;
    PERFORM relay_hosted.trim_model_notices();
END $$;

-- Rule writes and plan writes share the service lock and, when there is an
-- active scope, the scoped publication lock. Same-terms rebinds make no new
-- commercial revision. Only an emergency suspension may preempt a plan.
CREATE FUNCTION relay_hosted.fence_open_text_publication_plan()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE p relay_hosted.text_publication_plans;
BEGIN
    IF NOT EXISTS(SELECT FROM relay_hosted.text_publication_plans x
        WHERE (x.installation_id,x.model)=(NEW.installation_id,NEW.model) AND x.resolution IS NULL) THEN RETURN NEW; END IF;
    IF NEW.enabled THEN RAISE EXCEPTION USING ERRCODE='RH005', MESSAGE='model publication plan pending'; END IF;
    UPDATE relay_hosted.text_publication_plans x SET resolution='superseded',resolved_at=NEW.recorded_at
        WHERE (x.installation_id,x.model)=(NEW.installation_id,NEW.model) AND x.resolution IS NULL RETURNING * INTO p;
    PERFORM relay_hosted.publish_plan_notice(p,'superseded',NEW.recorded_at);
    RETURN NEW;
END $$;
CREATE TRIGGER fence_open_text_publication_plan BEFORE INSERT ON relay_hosted.text_publication_revisions
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.fence_open_text_publication_plan();

CREATE FUNCTION relay_hosted.lock_model_publication_plan(ctl relay_hosted.service_control, model_id text)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('text-publication-plan:'||(ctl).installation_id::text||':'||model_id,0));
    IF (ctl).qualification_scope_ref IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||(ctl).qualification_scope_ref::text||':'||model_id,0));
    END IF;
END $$;

CREATE FUNCTION relay_hosted.change_model_publication_plan(origin text, tag bytea, op uuid, model_id text, expected bigint,
    act text, planned uuid, time_s bigint, prices jsonb, explanation text, scope_ref uuid, sale_rev bigint,
    proof_credential bytea, proof_revision bigint,
    proof_counter bigint, proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; ss relay_hosted.admin_sessions; p relay_hosted.text_publication_plans;
    head relay_hosted.text_publication_revisions; terms relay_hosted.text_offers; basis relay_hosted.text_inventory;
    review relay_hosted.text_sale_reviews; effective timestamptz; source uuid;
    scope_until timestamptz; stamp timestamptz; proof_result text; confirmed uuid; audience uuid[];
BEGIN
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR model_id IS NULL OR model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        OR act IS NULL OR act NOT IN ('price','withdraw','cancel') THEN RETURN 'invalid'; END IF;
    IF act='cancel' THEN
        IF planned IS NULL OR planned=op OR time_s IS NOT NULL OR prices IS NOT NULL OR explanation IS NOT NULL
            OR scope_ref IS NOT NULL OR sale_rev IS NOT NULL
            THEN RETURN 'invalid'; END IF;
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
    IF proof_credential IS NOT NULL AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true
        THEN RETURN 'passkey_changed'; END IF;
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
            -- Check current supply at the published bounds without binding it to an offer.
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
    END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    IF act<>'cancel' THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication-plan-capacity',0));
        IF (SELECT count(*) FROM relay_hosted.text_publication_plans x
            WHERE x.installation_id=ctl.installation_id AND x.resolution IS NULL)>=32 THEN RETURN 'capacity'; END IF;
    END IF;
    SELECT outcome,confirmer,verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
        ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms);
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    IF act='cancel' THEN
        IF p.effective_at<=stamp THEN RETURN 'due'; END IF;
        UPDATE relay_hosted.text_publication_plans SET resolution='cancelled',resolved_at=stamp,cancel_operation=op,
            cancelled_by=ss.user_id,cancel_confirmer=confirmed WHERE id=p.id;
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
            actor_id,confirmer,announced_at,effective_at,audience)
        VALUES(op,ctl.installation_id,model_id,expected,scope_ref,prices,sale_rev,explanation,
            ss.user_id,confirmed,stamp,effective,audience) RETURNING * INTO p;
        PERFORM relay_hosted.publish_plan_notice(p,'announced',stamp);
    END IF;
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.due_model_publications(origin text)
RETURNS SETOF uuid LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT p.id FROM relay_hosted.text_publication_plans p
    JOIN relay_hosted.installations i ON i.id=p.installation_id
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    WHERE i.public_origin=$1 AND i.setup_state='claimed' AND s.restore_operation IS NULL
        AND p.resolution IS NULL AND p.effective_at<=statement_timestamp()
    ORDER BY p.effective_at,p.id LIMIT 32
$$;

CREATE FUNCTION relay_hosted.apply_model_publication(origin text, planned uuid)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; p relay_hosted.text_publication_plans; head relay_hosted.text_publication_revisions;
    r relay_hosted.text_model_rules; base relay_hosted.text_offers; terms relay_hosted.text_offers;
    stamp timestamptz; next_offer uuid; tariff bigint;
BEGIN
    SELECT s.* INTO ctl FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=origin AND i.setup_state='claimed' AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN 'inactive'; END IF;
    SELECT * INTO p FROM relay_hosted.text_publication_plans x WHERE x.id=planned AND x.installation_id=ctl.installation_id;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    PERFORM relay_hosted.lock_model_publication_plan(ctl,p.model);
    SELECT * INTO STRICT p FROM relay_hosted.text_publication_plans x WHERE x.id=planned;
    IF p.resolution IS NOT NULL THEN RETURN p.resolution; END IF;
    IF p.effective_at>clock_timestamp() THEN RETURN 'early'; END IF;
    SELECT * INTO head FROM relay_hosted.text_publication_revisions x
        WHERE (x.installation_id,x.model)=(p.installation_id,p.model) ORDER BY x.revision DESC LIMIT 1;
    IF head.revision IS DISTINCT FROM p.basis_revision OR (p.rates IS NULL AND NOT head.enabled) THEN RETURN 'conflict'; END IF;
    SELECT * INTO STRICT terms FROM relay_hosted.text_offers WHERE id=head.terms_offer_id;
    SELECT * INTO r FROM relay_hosted.text_model_rules x
        WHERE (x.scope_id,x.model)=(ctl.qualification_scope_ref,p.model) AND x.enabled FOR NO KEY UPDATE;
    IF r.id IS NOT NULL THEN
        SELECT * INTO STRICT base FROM relay_hosted.text_offers WHERE id=r.last_offer;
        IF (base.input_rate,base.cached_rate,base.output_rate,base.max_input_bytes,base.max_output_tokens,
            base.tokens_per_byte,base.overhead_tokens,base.close_after_s)
            IS DISTINCT FROM (terms.input_rate,terms.cached_rate,terms.output_rate,terms.max_input_bytes,terms.max_output_tokens,
                terms.tokens_per_byte,terms.overhead_tokens,terms.close_after_s) THEN RETURN 'conflict'; END IF;
    ELSE
        -- A detached tariff has the reviewed sizing but no live rule pointing
        -- to it. Publishing in a new scope still needs fresh review and supply.
        base:=terms;
    END IF;
    stamp:=clock_timestamp();
    IF stamp<p.effective_at THEN RETURN 'early'; END IF;
    UPDATE relay_hosted.text_publication_plans SET resolution='applied',resolved_at=stamp WHERE id=p.id;
    next_offer:=head.terms_offer_id;
    IF p.rates IS NOT NULL THEN
        SELECT max(t.revision)+1 INTO STRICT tariff FROM relay_hosted.text_offers t WHERE (t.scope_id,t.model)=(base.scope_id,p.model);
        next_offer:=gen_random_uuid();
        INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
            max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s,
            created_at,sale_review_revision)
        VALUES(next_offer,base.inventory_id,base.scope_id,base.source_id,base.provider_revision,base.base_url,base.model,tariff,
            base.max_input_bytes,base.max_output_tokens,base.tokens_per_byte,base.overhead_tokens,
            (p.rates->>'input')::numeric,(p.rates->>'cached')::numeric,(p.rates->>'output')::numeric,base.close_after_s,p.effective_at,
            CASE WHEN base.scope_id=p.scope_id THEN p.sale_review_revision END);
        IF r.id IS NOT NULL THEN
            UPDATE relay_hosted.text_model_rules SET last_offer=next_offer,revision=revision+1 WHERE id=r.id;
        END IF;
    ELSIF r.id IS NOT NULL THEN
        UPDATE relay_hosted.text_model_rules SET enabled=false,revision=revision+1 WHERE id=r.id;
    END IF;
    INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at,plan_id)
        VALUES(p.installation_id,p.model,head.revision+1,next_offer,head.enabled AND p.rates IS NOT NULL,stamp,p.id);
    PERFORM pg_advisory_xact_lock(hashtextextended('model-suspension-notices',0));
    PERFORM relay_hosted.trim_model_notices();
    RETURN 'applied';
END $$;

REVOKE ALL ON TABLE relay_hosted.text_publication_plans FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.trim_model_notices(),
    relay_hosted.publish_plan_notice(relay_hosted.text_publication_plans,text,timestamptz),
    relay_hosted.fence_open_text_publication_plan(),relay_hosted.lock_model_publication_plan(relay_hosted.service_control,text),
    relay_hosted.change_model_publication_plan(text,bytea,uuid,text,bigint,text,uuid,bigint,jsonb,text,uuid,bigint,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.due_model_publications(text),relay_hosted.apply_model_publication(text,uuid) FROM PUBLIC;
