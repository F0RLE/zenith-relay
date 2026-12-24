-- A withdrawal still needs a full day's notice. Only an explicit price
-- command can shorten the normal notice period.
ALTER TABLE relay_hosted.text_publication_plans
    DROP CONSTRAINT text_publication_plans_check1,
    ADD CONSTRAINT publication_effective_time CHECK (effective_at >= announced_at
        AND (rates IS NOT NULL OR effective_at >= announced_at + interval '24 hours')),
    ADD COLUMN replaces uuid UNIQUE REFERENCES relay_hosted.text_publication_plans(id),
    ADD COLUMN selection_operation uuid UNIQUE,
    ADD COLUMN immediate boolean NOT NULL DEFAULT false,
    ADD COLUMN notify_customers boolean NOT NULL DEFAULT true;

-- Caller holds the model lock. A published announcement is immutable: retire
-- it and issue a successor. For a brand-new selection the validated plan is
-- still private to this transaction, so finalize it in place before commit.
CREATE FUNCTION relay_hosted.time_price_plan(origin text, p relay_hosted.text_publication_plans,
    actor uuid, op uuid, time_s bigint, notify boolean, fresh boolean)
    RETURNS text LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE stamp timestamptz; effective timestamptz; recipients uuid[] := '{}'; result text;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('model-suspension-notices',0));
    stamp:=clock_timestamp();
    effective:=coalesce(to_timestamp(time_s),stamp);
    IF p.rates IS NULL OR p.resolution IS NOT NULL OR p.id IS NULL THEN RETURN 'conflict'; END IF;
    IF p.effective_at<=stamp THEN RETURN 'due'; END IF;
    IF time_s IS NOT NULL AND (time_s NOT BETWEEN 1 AND 253402300799 OR effective<=stamp)
        THEN RETURN 'past'; END IF;
    IF notify THEN
        SELECT coalesce(array_agg(w.id ORDER BY w.id),'{}') INTO recipients
        FROM relay_hosted.qualification_subjects q
        JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
        JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
        JOIN relay_hosted.users u ON u.id=w.owner_user_id
        JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(r.provider_id,q.subject_digest,u.id)
        WHERE q.scope_id=p.scope_id AND u.disabled_at IS NULL AND e.revoked_at IS NULL;
    END IF;
    DELETE FROM relay_hosted.service_notices WHERE publication_plan_id=p.id AND publication_event='announced';
    IF fresh THEN
        UPDATE relay_hosted.text_publication_plans SET selection_operation=op, announced_at=stamp,
            effective_at=effective, audience=recipients, immediate=time_s IS NULL, notify_customers=notify
            WHERE id=p.id RETURNING * INTO STRICT p;
    ELSE
        UPDATE relay_hosted.text_publication_plans SET resolution='superseded',resolved_at=stamp WHERE id=p.id;
        INSERT INTO relay_hosted.text_publication_plans(id,installation_id,model,basis_revision,scope_id,rates,
            sale_review_revision,reason,actor_id,announced_at,effective_at,audience,terms,replaces,immediate,notify_customers)
        VALUES(op,p.installation_id,p.model,p.basis_revision,p.scope_id,p.rates,p.sale_review_revision,p.reason,
            actor,stamp,effective,recipients,p.terms,p.id,time_s IS NULL,notify)
        RETURNING * INTO STRICT p;
    END IF;
    PERFORM relay_hosted.publish_plan_notice(p,'announced',stamp);
    IF time_s IS NULL THEN
        result:=relay_hosted.apply_model_publication(origin,p.id);
        IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007',MESSAGE=result; END IF;
    END IF;
    RETURN 'applied';
EXCEPTION WHEN SQLSTATE 'RH007' THEN RETURN SQLERRM;
END $$;

CREATE FUNCTION relay_hosted.retime_model_price(origin text, tag bytea, op uuid, requested text,
    expected bigint, planned uuid, time_s bigint, notify boolean, receipt_only boolean)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control; p relay_hosted.text_publication_plans;
BEGIN
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR op=planned OR planned IS NULL
        OR expected IS NULL OR requested IS NULL OR notify IS NULL OR receipt_only IS NULL
        OR time_s NOT BETWEEN 1 AND 253402300799 THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-publication-operation:'||op::text,0));
    SELECT * INTO p FROM relay_hosted.text_publication_plans x WHERE x.id=op OR x.cancel_operation=op;
    IF FOUND THEN
        RETURN CASE WHEN (p.id,p.installation_id,p.model,p.basis_revision,p.replaces,p.actor_id,p.notify_customers)
            =(op,ctl.installation_id,requested,expected,planned,sess.user_id,notify)
            AND p.immediate=(time_s IS NULL) AND (p.immediate OR p.effective_at=to_timestamp(time_s))
            THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF receipt_only THEN RETURN 'not_applied'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    IF sess.expires_at<=clock_timestamp() OR sess.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT * INTO p FROM relay_hosted.text_publication_plans x
        WHERE (x.id,x.installation_id,x.model,x.basis_revision)=(planned,ctl.installation_id,requested,expected)
        AND x.resolution IS NULL AND x.rates IS NOT NULL;
    IF NOT FOUND OR expected IS DISTINCT FROM (SELECT max(r.revision) FROM relay_hosted.text_publication_revisions r
        WHERE (r.installation_id,r.model)=(ctl.installation_id,requested)) THEN RETURN 'conflict'; END IF;
    IF ctl.mode<>'qualification' OR ctl.qualification_scope_ref IS DISTINCT FROM p.scope_id
        OR NOT EXISTS(SELECT FROM relay_hosted.configuration_revisions WHERE id=p.scope_id AND expires_at>clock_timestamp())
        THEN RETURN 'inactive'; END IF;
    RETURN relay_hosted.time_price_plan(origin,p,sess.user_id,op,time_s,notify,false);
END $$;

-- Reuse the full supplier validation, local binding, review and price checks.
-- Never attach timing to an unrelated plan or turn a stale schedule into an
-- immediate discount. Any failure rolls back both the review and its notice.
CREATE FUNCTION relay_hosted.choose_catalog_price(origin text, tag bytea, item_id uuid, op uuid,
    expected bigint, prices jsonb, supplier uuid, requested text, time_s bigint, notify boolean, act text)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE result text; p relay_hosted.text_publication_plans; replay boolean;
BEGIN
    IF op IS NULL OR item_id IS NULL OR expected IS NULL OR prices IS NULL OR notify IS NULL
        OR origin IS NULL OR tag IS NULL OR (supplier IS NULL)<>(requested IS NULL)
        OR act IS NULL OR act NOT IN ('save','supplier_use')
        OR (act='save' AND (supplier IS NOT NULL OR relay_hosted.valid_text_rates(prices) IS DISTINCT FROM true))
        OR time_s NOT BETWEEN 1 AND 253402300799 THEN RETURN 'invalid'; END IF;
    IF (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rule-operation:'||op::text,0));
    replay:=EXISTS(SELECT FROM relay_hosted.text_rule_changes c WHERE c.operation=op);
    IF supplier IS NULL THEN
        result:=relay_hosted.change_catalog_price(origin,tag,item_id,op,expected,act,prices);
    ELSE
        result:=relay_hosted.use_local_account_price(origin,tag,item_id,supplier,requested,expected,op,prices);
    END IF;
    IF result IS DISTINCT FROM 'applied' THEN RETURN coalesce(result,'invalid'); END IF;
    IF replay THEN
        SELECT * INTO p FROM relay_hosted.text_publication_plans WHERE selection_operation=op;
        RETURN CASE WHEN FOUND AND p.notify_customers=notify AND p.immediate=(time_s IS NULL)
            AND (p.immediate OR p.effective_at=to_timestamp(time_s)) THEN 'applied' ELSE 'conflict' END;
    END IF;
    SELECT x.* INTO p FROM relay_hosted.text_publication_plans x
        JOIN relay_hosted.text_inventory i ON (i.scope_id,i.model)=(x.scope_id,x.model)
        JOIN relay_hosted.latest_text_sale_review r ON (r.scope_id,r.model,r.revision)=(x.scope_id,x.model,x.sale_review_revision)
        WHERE i.id=item_id AND x.resolution IS NULL AND x.selection_operation IS NULL
            AND (supplier IS NOT NULL OR r.operation=op)
            AND CASE WHEN act='save' THEN x.rates=prices ELSE x.terms=prices END;
    IF NOT FOUND THEN RAISE EXCEPTION USING ERRCODE='RH007',MESSAGE='review_stale'; END IF;
    result:=relay_hosted.time_price_plan(origin,p,p.actor_id,op,time_s,notify,true);
    IF result<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007',MESSAGE=result; END IF;
    RETURN result;
EXCEPTION WHEN SQLSTATE 'RH007' THEN RETURN SQLERRM;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.time_price_plan(text,relay_hosted.text_publication_plans,uuid,uuid,bigint,boolean,boolean),
    relay_hosted.retime_model_price(text,bytea,uuid,text,bigint,uuid,bigint,boolean,boolean),
    relay_hosted.choose_catalog_price(text,bytea,uuid,uuid,bigint,jsonb,uuid,text,bigint,boolean,text) FROM PUBLIC;

-- A cancelled review remains in the audit trail, but toggling pool access
-- must not schedule it again. A new explicit choice has a new review revision.
ALTER FUNCTION relay_hosted.apply_catalog_model_price(text,bytea,relay_hosted.service_control,text,jsonb,bigint,boolean)
    RENAME TO apply_reviewed_catalog_price;
CREATE FUNCTION relay_hosted.apply_catalog_model_price(origin text, tag bytea,
    ctl relay_hosted.service_control, requested text, official jsonb, official_until bigint, activating boolean)
    RETURNS text LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF activating AND EXISTS(
        SELECT FROM relay_hosted.latest_text_sale_review r
        JOIN relay_hosted.text_publication_plans p ON (p.scope_id,p.model,p.sale_review_revision)=(r.scope_id,r.model,r.revision)
        WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested) AND p.resolution='cancelled'
    ) THEN
        IF EXISTS(SELECT FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
            CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s
            WHERE (r.scope_id,r.model)=(ctl.qualification_scope_ref,requested) AND r.enabled)
            THEN RETURN 'applied'; END IF;
        RETURN 'inactive';
    END IF;
    RETURN relay_hosted.apply_reviewed_catalog_price(origin,tag,ctl,requested,official,official_until,activating);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.apply_catalog_model_price(text,bytea,relay_hosted.service_control,text,jsonb,bigint,boolean)
    FROM PUBLIC;
