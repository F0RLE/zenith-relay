CREATE FUNCTION relay_hosted.model_publication_due(installation uuid, model_id text, removal_only boolean, stamp timestamptz)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_publication_plans p
        WHERE (p.installation_id,p.model)=($1,$2) AND p.resolution IS NULL
            AND p.effective_at<=$4 AND (NOT $3 OR p.rates IS NULL))
$$;

CREATE OR REPLACE VIEW relay_hosted.active_text_listings AS
    SELECT h.public_origin,r.id AS item,o.*
    FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer AND o.inventory_id=r.id
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.mode='qualification'
    JOIN relay_hosted.installations h ON h.id=s.installation_id
    WHERE r.enabled AND r.admitted AND NOT relay_hosted.model_publication_due(h.id,o.model,false,clock_timestamp())
        AND EXISTS(SELECT FROM relay_hosted.text_offer_supply(o));

CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text,oid uuid,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply uuid[]; installation uuid;
BEGIN
    SELECT * INTO o FROM relay_hosted.text_offers WHERE id=oid;
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT w.available_micro_usd INTO STRICT balance FROM relay_hosted.wallets w WHERE w.workspace_id=space FOR NO KEY UPDATE;
    IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    IF op IS NOT NULL THEN
        SELECT * INTO r FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.key_id=kid AND x.operation_tag=op;
        IF FOUND THEN
            IF r.input_tag IS DISTINCT FROM body_tag OR r.streaming IS DISTINCT FROM wants_stream THEN result:='conflict';
            ELSE rid:=r.id; result:=CASE WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END; END IF; space:=NULL;
            RETURN NEXT; RETURN;
        END IF;
    END IF;
    IF o.id IS NULL OR requested_model IS DISTINCT FROM o.model OR input_bytes IS NULL OR output_cap IS NULL
        OR wants_stream IS NULL OR input_bytes NOT BETWEEN 1 AND o.max_input_bytes OR output_cap NOT BETWEEN 1 AND o.max_output_tokens THEN
        result:='unoffered'; RETURN NEXT; RETURN; END IF;
    IF relay_hosted.lock_text_authority(origin,oid,kid,proof) IS DISTINCT FROM space
        OR NOT EXISTS(SELECT FROM relay_hosted.text_model_rules t WHERE t.id=o.inventory_id AND t.last_offer=oid) THEN
        result:='unoffered'; RETURN NEXT; RETURN; END IF;
    SELECT array_agg(p.id ORDER BY p.id) INTO supply FROM relay_hosted.text_offer_supply(o) p
        WHERE NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=p.id);
    IF supply IS NULL THEN result:='unoffered'; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.closed_at IS NULL)>=20 THEN
        result:='capacity'; RETURN NEXT; RETURN; END IF;
    SELECT s.admission_epoch,s.installation_id INTO epoch,installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id;
    sized:=input_bytes*o.tokens_per_byte+o.overhead_tokens;
    stamp:=clock_timestamp();
    -- The rule is share-locked, but time can pass after the catalog read.
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN; END IF;
    held:=relay_hosted.text_cost_bound(sized,output_cap,o.input_rate,o.cached_rate,o.output_rate);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply,wants_stream) RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.claim_text_candidate(origin text,rid uuid,aid uuid,space uuid,kid uuid,src uuid,
    model text,auth_rev bigint,tariff_rev bigint,bound bigint,tag bytea,input_cap integer,output_cap integer,
    inventory uuid,purchase_rev bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE proof bytea; o relay_hosted.text_offers; req relay_hosted.text_requests; p relay_hosted.text_supply_binding;
    stamp timestamptz; key_expires timestamptz; purchase_bound bigint; state text; installation uuid;
BEGIN
    SELECT x.* INTO o FROM relay_hosted.text_offers x JOIN relay_hosted.text_requests r ON r.offer_id=x.id
        WHERE r.id=rid AND r.attempt_id=aid AND r.workspace_id=space AND r.key_id=kid;
    IF NOT FOUND OR (o.model,o.revision,o.max_input_bytes)<>(model,tariff_rev,input_cap) THEN RETURN 'denied'; END IF;
    SELECT k.verifier,k.expires_at INTO proof,key_expires FROM relay_hosted.customer_keys k WHERE k.id=kid AND k.workspace_id=space;
    IF proof IS NULL OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM space THEN RETURN 'denied'; END IF;
    SELECT s.installation_id INTO installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id AND s.admission_epoch=auth_rev;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM FROM relay_hosted.text_model_rules r WHERE r.id=inventory AND r.admitted AND r.purchase_revision=purchase_rev FOR SHARE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT * INTO req FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.workspace_id,r.key_id,r.offer_id,r.held,r.send_tag,r.output_bound)
            =(rid,aid,space,kid,o.id,bound,tag,output_cap) AND r.authority_epoch=auth_rev AND r.execution='reserved'
            AND inventory=ANY(coalesce(r.supply_items,ARRAY[o.inventory_id])) FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    SELECT * INTO p FROM relay_hosted.text_offer_supply(o) x
        WHERE x.id=inventory AND x.source_id=src AND x.rate_revision=purchase_rev;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    -- Only removal stops already-held work at the deadline. A price change
    -- must never force a queued request to buy at the new tariff.
    IF req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp) THEN RETURN 'denied'; END IF;
    purchase_bound:=relay_hosted.text_cost_bound(req.input_bound,req.output_bound,p.input_rate,p.cached_rate,p.output_rate);
    state:=relay_hosted.text_source_state(src,p.model,purchase_bound,stamp);
    IF state='busy' THEN RETURN 'busy'; END IF;
    IF state IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    UPDATE relay_hosted.text_requests SET execution='dispatched',claimed_at=stamp WHERE id=rid;
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd)
        VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound);
    RETURN 'claimed';
END $$;

CREATE FUNCTION relay_hosted.owner_model_publications(origin text,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=origin;
    RETURN jsonb_build_object(
        'earliest_effective_at_s',floor(extract(epoch FROM statement_timestamp()))::bigint+86401,
        'items',coalesce((
        WITH models AS (
            SELECT r.model FROM relay_hosted.text_model_rules r
                WHERE r.scope_id=ctl.qualification_scope_ref AND (r.enabled OR r.admitted)
            UNION
            SELECT p.model FROM relay_hosted.text_publication_plans p WHERE p.installation_id=ctl.installation_id AND p.resolution IS NULL
        ), audience AS (
            SELECT w.id FROM relay_hosted.qualification_subjects q
            JOIN relay_hosted.configuration_revisions c ON c.id=q.scope_id
            JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
            JOIN relay_hosted.users u ON u.id=w.owner_user_id
            JOIN relay_hosted.external_identities e ON (e.provider_id,e.subject_digest,e.user_id)=(c.provider_id,q.subject_digest,u.id)
            WHERE q.scope_id=ctl.qualification_scope_ref AND c.expires_at>statement_timestamp()
                AND u.disabled_at IS NULL AND e.revoked_at IS NULL
        ), impact AS (
            SELECT (SELECT count(*) FROM audience) AS workspaces,
                (SELECT count(*) FROM relay_hosted.customer_keys k JOIN audience a ON k.workspace_id=a.id
                    WHERE k.scope_id=ctl.qualification_scope_ref
                        AND relay_hosted.qualified_key_workspace(origin,k.id,k.verifier)=a.id) AS keys
        )
        SELECT jsonb_agg(jsonb_build_object('model',m.model,'revision',head.revision::text,'enabled',head.enabled,
            'scope_id',CASE WHEN ctl.mode='qualification' AND c.expires_at>statement_timestamp()
                THEN c.id END,
            'rates',relay_hosted.text_rates(o),'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens,
            'impact',jsonb_build_object('workspaces',i.workspaces,'keys',i.keys,'reserved',r.unclaimed,'holds',r.holds),
            'pending',CASE WHEN p.id IS NOT NULL THEN jsonb_build_object(
                'id',p.id,'action',CASE WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,'rates',p.rates,'reason',p.reason,
                'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint,
                'announced_at_s',floor(extract(epoch FROM p.announced_at))::bigint,'recipients',cardinality(p.audience),
                'due',p.effective_at<=statement_timestamp()) END) ORDER BY m.model)
        FROM models m CROSS JOIN impact i
        CROSS JOIN LATERAL (SELECT * FROM relay_hosted.text_publication_revisions x
            WHERE (x.installation_id,x.model)=(ctl.installation_id,m.model) ORDER BY x.revision DESC LIMIT 1) head
        JOIN relay_hosted.text_offers o ON o.id=head.terms_offer_id
        LEFT JOIN relay_hosted.configuration_revisions c ON c.id=ctl.qualification_scope_ref
        LEFT JOIN relay_hosted.text_publication_plans p
            ON (p.installation_id,p.model)=(ctl.installation_id,m.model) AND p.resolution IS NULL
        CROSS JOIN LATERAL (SELECT count(*) FILTER (WHERE x.execution='reserved') AS unclaimed,count(*) AS holds
            FROM relay_hosted.text_requests x JOIN relay_hosted.text_offers t ON t.id=x.offer_id
            WHERE x.closed_at IS NULL AND (t.scope_id,t.model)=(ctl.qualification_scope_ref,m.model)) r
    ),'[]'::jsonb));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_text_models(origin text,provider uuid,binding bytea,token bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('model',l.model,'publisher',m.publisher,
        'protocol','responses','revision',l.revision::text,'effective_at_s',floor(extract(epoch FROM l.created_at))::bigint,
        'rates',relay_hosted.text_rates(o)) || CASE WHEN p.id IS NOT NULL THEN jsonb_build_object(
            'scheduled_change',jsonb_build_object('action',CASE WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,
                'rates',p.rates,'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint))
            ELSE '{}'::jsonb END || CASE WHEN applied.id IS NOT NULL THEN jsonb_build_object(
                'price_publication',jsonb_build_object('revision',(applied.basis_revision+1)::text,
                    'effective_at_s',floor(extract(epoch FROM applied.effective_at))::bigint))
            ELSE '{}'::jsonb END ORDER BY m.display_index),'[]')
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        JOIN relay_hosted.customer_catalog_listings(origin,space) l ON l.model=m.model AND l.scope_id=s.qualification_scope_ref
        JOIN relay_hosted.text_offers o ON o.id=l.id
        LEFT JOIN relay_hosted.text_publication_plans p ON (p.installation_id,p.model)=(h.id,l.model) AND p.resolution IS NULL
        LEFT JOIN relay_hosted.text_publication_plans applied ON applied.rates IS NOT NULL AND applied.id=(
            SELECT x.plan_id FROM relay_hosted.text_publication_revisions x WHERE (x.installation_id,x.model)=(h.id,l.model)
            ORDER BY x.revision DESC LIMIT 1)
        WHERE h.public_origin=origin);
END $$;

CREATE FUNCTION relay_hosted.model_notice_fields(n relay_hosted.service_notices)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN (n).suspended_model IS NOT NULL THEN jsonb_build_object('suspended_model',(n).suspended_model)
        ELSE coalesce((SELECT jsonb_build_object('model_change',jsonb_build_object('model',p.model,
            'action',CASE WHEN (n).publication_event<>'announced' THEN 'cancel'
                WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,
            'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint,
            'rates',CASE WHEN (n).publication_event='announced' THEN p.rates END))
        FROM relay_hosted.text_publication_plans p WHERE p.id=(n).publication_plan_id),'{}'::jsonb) END
$$;

-- Plan notices follow the same stable recipient, not a previous login or key.
-- Manual and emergency notices remain scoped to the approval that published them.
CREATE OR REPLACE FUNCTION relay_hosted.customer_service_notices(origin text,provider uuid,binding bytea,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,tag) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',n.id,'title',n.title,'message',n.message,'read',inbox.read_at IS NOT NULL,
        'published_at_ms',floor(extract(epoch FROM n.published_at)*1000)::bigint)
        || relay_hosted.model_notice_fields(n)
        ORDER BY n.published_at DESC,n.id)
        FROM relay_hosted.customer_sessions sess JOIN relay_hosted.service_notice_inbox inbox
            ON inbox.workspace_id=space AND inbox.user_id=sess.user_id
        JOIN relay_hosted.service_notices n ON n.id=inbox.notice_id
            AND (n.scope_id=sess.scope_id OR n.publication_plan_id IS NOT NULL)
        WHERE sess.verifier=tag AND n.expires_at>clock_timestamp()),'[]'));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.read_service_notices(origin text,provider uuid,binding bytea,tag bytea,ids uuid[])
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid; matched integer; stamp timestamptz;
BEGIN
    IF cardinality(ids) NOT BETWEEN 1 AND 96 OR array_position(ids,NULL) IS NOT NULL THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.singleton AND i.public_origin=origin FOR SHARE OF s;
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,tag) a;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp := clock_timestamp();
    SELECT count(*) INTO matched FROM (
        SELECT inbox.notice_id FROM relay_hosted.customer_sessions sess JOIN relay_hosted.service_notice_inbox inbox
            ON inbox.workspace_id=space AND inbox.user_id=sess.user_id
        JOIN relay_hosted.service_notices n ON n.id=inbox.notice_id
            AND (n.scope_id=sess.scope_id OR n.publication_plan_id IS NOT NULL)
        WHERE sess.verifier=tag AND n.expires_at>stamp AND n.id=ANY(ids)
        ORDER BY inbox.notice_id FOR UPDATE OF inbox
    ) own;
    IF matched<>cardinality(ids) THEN RETURN 'missing'; END IF;
    UPDATE relay_hosted.service_notice_inbox SET read_at=stamp
        WHERE workspace_id=space AND notice_id=ANY(ids) AND read_at IS NULL;
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_service_notices(origin text,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',n.id,'revision',n.revision,'title',n.title,'message',n.message,
        'published_at_ms',floor(extract(epoch FROM n.published_at)*1000)::bigint,'recipient_count',n.recipient_count)
        || relay_hosted.model_notice_fields(n) ORDER BY n.published_at IS NOT NULL,n.updated_at DESC,n.id)
        FROM relay_hosted.service_notices n WHERE n.expires_at IS NULL OR n.expires_at>statement_timestamp()),'[]'));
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

    SELECT s.* INTO ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.singleton AND i.public_origin=origin AND i.setup_state='claimed'
            AND s.restore_operation IS NULL FOR UPDATE OF i,s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;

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
        IF (SELECT count(*) FROM relay_hosted.service_notices
            WHERE expires_at>stamp AND suspension_operation IS NULL AND publication_plan_id IS NULL)>=32 THEN RETURN 'capacity'; END IF;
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

REVOKE ALL ON FUNCTION relay_hosted.model_publication_due(uuid,text,boolean,timestamptz),
    relay_hosted.owner_model_publications(text,bytea),relay_hosted.model_notice_fields(relay_hosted.service_notices) FROM PUBLIC;
