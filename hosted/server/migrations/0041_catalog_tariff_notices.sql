ALTER TABLE relay_hosted.text_publication_plans ADD COLUMN terms jsonb;

CREATE OR REPLACE FUNCTION relay_hosted.change_model_publication_plan(origin text, tag bytea, op uuid, model_id text,
    expected bigint, act text, planned uuid, time_s bigint, prices jsonb, explanation text, scope_ref uuid,
    sale_rev bigint, receipt_only boolean) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control; ss relay_hosted.admin_sessions; p relay_hosted.text_publication_plans;
    head relay_hosted.text_publication_revisions; previous relay_hosted.text_offers; basis relay_hosted.text_inventory;
    review relay_hosted.text_sale_reviews; effective timestamptz; source uuid; terms jsonb;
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
    ELSE
        IF p.id IS NOT NULL THEN RETURN 'plan_pending'; END IF;
        IF ctl.mode<>'qualification' OR ctl.qualification_scope_ref IS DISTINCT FROM scope_ref OR (act='withdraw' AND NOT head.enabled)
            THEN RETURN 'inactive'; END IF;
        SELECT q.expires_at INTO STRICT scope_until FROM relay_hosted.configuration_revisions q WHERE q.id=scope_ref;
        IF scope_until<=clock_timestamp() THEN RETURN 'inactive'; END IF;
        IF act='price' THEN
            SELECT * INTO STRICT previous FROM relay_hosted.text_offers WHERE id=head.terms_offer_id;
            SELECT * INTO STRICT basis FROM relay_hosted.text_inventory WHERE id=previous.inventory_id;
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
            terms:=relay_hosted.text_reviewed_terms(review,previous,prices);
            IF NOT relay_hosted.text_terms_increase(terms,relay_hosted.text_offer_terms(previous)) THEN RETURN 'invalid'; END IF;
            IF EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c
                WHERE c.offer_id=previous.id AND c.default_responses_write AND NOT terms?'short')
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
        IF act='price' AND NOT EXISTS(SELECT FROM relay_hosted.text_basis_supply(basis,true) b
            JOIN relay_hosted.text_purchase_rates purchase ON (purchase.item,purchase.revision)=(b.id,b.rate_revision)
            WHERE least(b.valid_until,b.scope_expires_at)>stamp
                AND relay_hosted.text_terms_fit(terms,relay_hosted.text_purchase_terms(purchase))) THEN RETURN 'inactive'; END IF;
        SELECT coalesce(array_agg(w.id ORDER BY w.id),'{}') INTO audience
        FROM relay_hosted.qualification_subjects q
        JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
        JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
        JOIN relay_hosted.users u ON u.id=w.owner_user_id
        JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(r.provider_id,q.subject_digest,u.id)
        WHERE q.scope_id=ctl.qualification_scope_ref AND u.disabled_at IS NULL AND e.revoked_at IS NULL;
        INSERT INTO relay_hosted.text_publication_plans(id,installation_id,model,basis_revision,scope_id,rates,sale_review_revision,
            reason,actor_id,announced_at,effective_at,audience,terms)
        VALUES(op,ctl.installation_id,model_id,expected,scope_ref,prices,sale_rev,explanation,ss.user_id,stamp,effective,audience,terms)
        RETURNING * INTO p;
        PERFORM relay_hosted.publish_plan_notice(p,'announced',stamp);
    END IF;
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.apply_model_publication(origin text, planned uuid) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control; p relay_hosted.text_publication_plans; head relay_hosted.text_publication_revisions;
    r relay_hosted.text_model_rules; previous relay_hosted.text_offers; base relay_hosted.text_inventory;
    stamp timestamptz; next_offer uuid; next relay_hosted.text_offers; terms jsonb;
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
    SELECT * INTO STRICT previous FROM relay_hosted.text_offers WHERE id=head.terms_offer_id;
    SELECT * INTO r FROM relay_hosted.text_model_rules x
        WHERE (x.scope_id,x.model)=(ctl.qualification_scope_ref,p.model) AND x.enabled FOR NO KEY UPDATE;
    IF r.id IS NOT NULL AND NOT EXISTS(SELECT FROM relay_hosted.text_offers o
        WHERE o.id=r.last_offer AND relay_hosted.text_offer_terms(o)=relay_hosted.text_offer_terms(previous)
            AND (o.max_input_bytes,o.max_output_tokens,o.tokens_per_byte,o.overhead_tokens,o.close_after_s)
                =(previous.max_input_bytes,previous.max_output_tokens,previous.tokens_per_byte,previous.overhead_tokens,previous.close_after_s))
        THEN RETURN 'conflict'; END IF;
    IF p.rates IS NOT NULL THEN
        SELECT * INTO STRICT base FROM relay_hosted.text_inventory i WHERE i.id=coalesce(r.id,previous.inventory_id);
        terms:=coalesce(p.terms,relay_hosted.text_offer_terms(previous)||p.rates);
    END IF;
    stamp:=clock_timestamp();
    IF stamp<p.effective_at THEN RETURN 'early'; END IF;
    UPDATE relay_hosted.text_publication_plans SET resolution='applied',resolved_at=stamp WHERE id=p.id;
    next_offer:=head.terms_offer_id;
    IF p.rates IS NOT NULL THEN
        next:=relay_hosted.write_catalog_text_offer(base,previous,terms,
            CASE WHEN base.scope_id=p.scope_id THEN p.sale_review_revision END,p.effective_at);
        next_offer:=next.id;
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

CREATE OR REPLACE FUNCTION relay_hosted.publish_plan_notice(p relay_hosted.text_publication_plans,event text,stamp timestamptz)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
    AS $$
DECLARE notice uuid; title text; body text; effective text; detail text; wire text;
BEGIN
    IF cardinality(p.audience)=0 THEN RETURN; END IF;
    effective:=to_char(p.effective_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||' UTC';
    IF event='announced' AND p.rates IS NOT NULL THEN
        title:='Model price change';
        SELECT i.wire_api INTO wire FROM relay_hosted.text_publication_revisions r
            JOIN relay_hosted.text_offers o ON o.id=r.terms_offer_id JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
            WHERE (r.installation_id,r.model,r.revision)=(p.installation_id,p.model,p.basis_revision);
        SELECT string_agg(format('%s: %s',CASE WHEN n=0 THEN 'Base' ELSE format('Over %s input tokens',n) END,prices),
            E'\n' ORDER BY n) INTO detail
        FROM relay_hosted.text_price_edges(coalesce(p.terms,p.rates),'{}') n
        CROSS JOIN LATERAL (SELECT string_agg(trim_scale(value::numeric)::text||' '||CASE key
            WHEN 'cached' THEN 'cache read' WHEN 'short' THEN CASE wire WHEN 'messages' THEN '5m write' ELSE '30m write' END
            WHEN 'long' THEN CASE wire WHEN 'messages' THEN '1h write' ELSE '12h write' END ELSE key END,', '
            ORDER BY array_position(ARRAY['input','output','cached','short','long'],key)) AS prices
            FROM jsonb_each_text(relay_hosted.text_price_at(coalesce(p.terms,p.rates),n::bigint+1))) r;
        body:=format('%s: rates in USD per million tokens starting %s.%s%s',p.model,effective,E'\n',detail);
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
