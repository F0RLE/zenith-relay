CREATE FUNCTION relay_hosted.member_source_model_ids(iid uuid,src uuid,scope uuid,epoch bigint,stamp timestamptz)
RETURNS SETOF text LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT m COLLATE "C"
    FROM relay_hosted.catalog_refresh_routes(iid,ARRAY[src]) r
    JOIN relay_hosted.web_source_catalogs c ON (c.installation_id,c.source_id)=(iid,r.source_id)
        AND c.expires_at>stamp
        AND (c.scope_id,c.provider_revision,c.proxy_revision,c.uses_proxy,c.source_revision,c.authorization_epoch)
            =(scope,(r.binding->>'provider_revision')::bigint,(r.binding->>'proxy_revision')::bigint,
                (r.binding->>'uses_proxy')::boolean,(r.binding->>'source_revision')::bigint,
                (r.binding->>'authorization_epoch')::bigint)
    CROSS JOIN LATERAL unnest(c.models) m
    UNION
    SELECT i.model COLLATE "C" FROM relay_hosted.text_inventory i
    JOIN relay_hosted.text_model_rules r ON r.id=i.id
    JOIN relay_hosted.configuration_revisions q ON q.id=i.scope_id
    WHERE (i.scope_id,i.source_id,i.inventory_epoch)=(scope,src,epoch)
        AND (r.admitted OR least(i.valid_until,q.expires_at)>stamp)
        AND relay_hosted.text_source_matches(iid,src,i.provider_revision,i.proxy_revision,i.uses_proxy)
    UNION
    SELECT o.model COLLATE "C" FROM relay_hosted.text_offers o
    JOIN relay_hosted.image_generation_offers a ON a.offer_id=o.id
    WHERE (o.scope_id,o.source_id,a.inventory_epoch)=(scope,src,epoch)
        AND relay_hosted.text_source_matches(iid,src,o.provider_revision,a.proxy_revision,a.uses_proxy)
$$;
REVOKE ALL ON FUNCTION relay_hosted.member_source_model_ids(uuid,uuid,uuid,bigint,timestamptz) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.owner_member_models(origin text,tag bytea,source uuid)
RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    RETURN coalesce((SELECT jsonb_build_object(
        'scope_id',s.qualification_scope_ref,'source_revision',coalesce(v.revision,0)::text,
        'revision',coalesce((SELECT max(p.revision) FROM relay_hosted.source_model_policy_changes p
            WHERE (p.installation_id,p.source_id)=(h.id,source)),0)::text,
        'items',coalesce(models.items,'[]'::jsonb))
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.connection_secret_slots cs
            ON (cs.installation_id,cs.connection_id,cs.purpose)=(h.id,source,'provider') AND cs.generation IS NOT NULL
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(h.id,source)
        CROSS JOIN LATERAL (
            SELECT jsonb_agg(jsonb_build_object('model',m.model,'allowed',b.model IS NULL)
                ORDER BY m.model COLLATE "C") AS items
            FROM relay_hosted.member_source_model_ids(h.id,source,s.qualification_scope_ref,
                coalesce(v.inventory_epoch,0),statement_timestamp()) m(model)
            LEFT JOIN relay_hosted.source_model_blocks b
                ON (b.installation_id,b.source_id,b.model)=(h.id,source,m.model COLLATE "C")
        ) models
        WHERE h.public_origin=origin AND s.mode='qualification' AND s.qualification_scope_ref IS NOT NULL
            AND v.action IS DISTINCT FROM 'trash'), '{"error":"missing"}'::jsonb);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_member_models(origin text,tag bytea,source uuid,op uuid,scope uuid,lifecycle_rev bigint,
    expected bigint,delta jsonb,proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,
    proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; sc relay_hosted.service_control; v relay_hosted.source_serving;
    prior relay_hosted.source_model_policy_changes; model_id text; known text[]; confirmed uuid; stamp timestamptz;
    proof_result text;
BEGIN
    IF source IS NULL OR source='00000000-0000-0000-0000-000000000000'
        OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR scope IS NULL OR scope='00000000-0000-0000-0000-000000000000'
        OR lifecycle_rev IS NULL OR lifecycle_rev<0 OR expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR jsonb_typeof(delta) IS DISTINCT FROM 'object' OR delta='{}'::jsonb OR octet_length(delta::text)>57344
        THEN RETURN 'invalid'; END IF;
    -- One batch covers both 128-model inventories plus image offers.
    IF (SELECT count(*) FROM jsonb_each(delta))>384 OR EXISTS(SELECT FROM jsonb_each(delta) d
        WHERE d.key COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$' OR jsonb_typeof(d.value)<>'boolean')
        THEN RETURN 'invalid'; END IF;

    -- The owner session holds the service row against catalog refresh.
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT sc FROM relay_hosted.service_control s JOIN relay_hosted.installations h ON h.id=s.installation_id
        WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-model-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.source_model_policy_changes p
        WHERE p.installation_id=sc.installation_id AND p.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.source_id,prior.scope_id,prior.source_revision,prior.revision-1,prior.actor,prior.changes)
        =(source,scope,lifecycle_rev,expected,ss.user_id,delta) THEN 'applied' ELSE 'conflict' END; END IF;
    IF sc.mode<>'qualification' OR sc.qualification_scope_ref IS DISTINCT FROM scope THEN RETURN 'conflict'; END IF;
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true
        THEN RETURN 'passkey_changed'; END IF;

    -- Match lifecycle lock order and leave rule rows to dispatch.
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    FOR model_id IN SELECT key FROM jsonb_each(delta) ORDER BY key COLLATE "C" LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||scope::text||':'||model_id,0));
    END LOOP;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||source::text,0));
    PERFORM FROM relay_hosted.connection_secret_slots cs WHERE (cs.installation_id,cs.connection_id,cs.purpose)
        =(sc.installation_id,source,'provider') AND cs.generation IS NOT NULL FOR SHARE;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO v FROM relay_hosted.source_serving l WHERE (l.installation_id,l.source_id)=(sc.installation_id,source);
    IF coalesce(v.revision,0)<>lifecycle_rev OR v.action='trash' OR expected<>coalesce(
        (SELECT max(p.revision) FROM relay_hosted.source_model_policy_changes p
            WHERE (p.installation_id,p.source_id)=(sc.installation_id,source)),0) THEN RETURN 'conflict'; END IF;
    known:=ARRAY(SELECT relay_hosted.member_source_model_ids(sc.installation_id,source,scope,
        coalesce(v.inventory_epoch,0),clock_timestamp()));
    IF EXISTS(SELECT FROM jsonb_each(delta) d
        LEFT JOIN relay_hosted.source_model_blocks b
            ON (b.installation_id,b.source_id,b.model)=(sc.installation_id,source,d.key COLLATE "C")
        WHERE (d.value='true'::jsonb)=(b.model IS NULL) OR NOT (d.key COLLATE "C"=ANY(known)))
        THEN RETURN 'conflict'; END IF;

    IF proof_credential IS NULL THEN
        IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
            THEN RETURN 'denied'; END IF;
        RETURN 'fresh_required';
    END IF;
    SELECT outcome,confirmer,verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
        ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms);
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;

    INSERT INTO relay_hosted.source_model_policy_changes(installation_id,source_id,revision,operation_id,actor,scope_id,
        source_revision,changes,changed_at,confirmed_by_passkey_id)
        VALUES(sc.installation_id,source,expected+1,op,ss.user_id,scope,lifecycle_rev,delta,stamp,confirmed);
    DELETE FROM relay_hosted.source_model_blocks b
        WHERE (b.installation_id,b.source_id)=(sc.installation_id,source) AND delta->b.model='true'::jsonb;
    INSERT INTO relay_hosted.source_model_blocks(installation_id,source_id,model)
        SELECT sc.installation_id,source,d.key FROM jsonb_each(delta) d WHERE d.value='false'::jsonb;
    RETURN 'applied';
END $$;

-- Filter the selected image offer, without falling back to an old tariff.
-- The dispatch claim reads this again under the same source lock as the edit.
CREATE OR REPLACE FUNCTION relay_hosted.live_image_offers(origin text, stamp timestamptz)
RETURNS SETOF relay_hosted.image_generation_offers LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT a.* FROM relay_hosted.installations h
    JOIN relay_hosted.service_control s ON s.installation_id=h.id
    CROSS JOIN LATERAL (
        SELECT DISTINCT ON (o.model,f.action,f.preset) o.* FROM relay_hosted.text_offers o
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=o.id
        WHERE o.scope_id=s.qualification_scope_ref ORDER BY o.model,f.action,f.preset,o.revision DESC
    ) o
    JOIN relay_hosted.image_generation_offers a ON a.offer_id=o.id
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(h.id,o.source_id)
    WHERE h.public_origin=$1 AND s.mode='qualification' AND a.checked_at<=$2 AND a.valid_until>$2
        AND a.inventory_epoch=coalesce(v.inventory_epoch,0) AND NOT coalesce(v.paused,false)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
            WHERE (b.installation_id,b.source_id,b.model)=(h.id,o.source_id,o.model))
        AND relay_hosted.text_source_matches(h.id,o.source_id,o.provider_revision,a.proxy_revision,a.uses_proxy)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_fences f WHERE f.offer_id=o.id)
        AND (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c
            WHERE c.source_id=o.source_id ORDER BY c.revision DESC LIMIT 1)>=a.purchase_bound_micro_usd
$$;
