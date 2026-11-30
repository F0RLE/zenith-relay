-- These checks were created without explicit names. Match the two columns
-- rather than depending on their generated suffixes on upgraded databases.
DO $$
DECLARE t regclass; field text; constraint_name text;
BEGIN
    FOR t,field IN SELECT * FROM (VALUES
        ('relay_hosted.desktop_source_copies'::regclass,'device_revision'),
        ('relay_hosted.desktop_pool_reviews'::regclass,'applied_at')) AS targets(r,a)
    LOOP
        SELECT c.conname INTO STRICT constraint_name FROM pg_constraint c
            JOIN pg_attribute p ON (p.attrelid,p.attname)=(t,'confirmed_by_passkey_id')
            JOIN pg_attribute f ON (f.attrelid,f.attname)=(t,field::name)
            WHERE c.conrelid=t AND c.contype='c' AND c.conkey @> ARRAY[p.attnum,f.attnum];
        EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I',t,constraint_name);
    END LOOP;
END $$;

ALTER TABLE relay_hosted.desktop_source_copies ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CONSTRAINT desktop_copy_confirmation CHECK (
        num_nonnulls(confirmed_by_passkey_id,approval_id)=num_nonnulls(device_revision));
ALTER TABLE relay_hosted.desktop_pool_reviews ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CONSTRAINT desktop_pool_confirmation CHECK (
        num_nonnulls(confirmed_by_passkey_id,approval_id)=num_nonnulls(applied_at));

CREATE OR REPLACE FUNCTION relay_hosted.review_source_copy(origin text,tag bytea,iid uuid,device uuid,op uuid,source uuid,
    spec jsonb,proof bytea,payload bytea,device_rev bigint,proof_credential bytea,proof_revision bigint,
    proof_counter bigint,proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; stamp timestamptz; d relay_hosted.management_devices;
    c relay_hosted.desktop_source_copies; result text; proof_result text; confirmer uuid; approval uuid;
BEGIN
    IF origin NOT LIKE 'https://%' OR iid IS NULL OR device IS NULL OR op IS NULL OR source IS NULL
        OR spec IS NULL OR octet_length(spec::text)>2048
        OR NOT spec @> jsonb_build_object('origin',origin,'installation_id',iid,'device_id',device,'operation_id',op,'source_id',source)
        OR octet_length(proof) IS DISTINCT FROM 32 OR octet_length(payload) IS DISTINCT FROM 32
        OR device_rev NOT BETWEEN 1 AND 3 OR (device_rev IS NULL AND proof_credential IS NOT NULL)
        THEN RETURN '{"state":"invalid"}'; END IF;
    IF device_rev IS NULL THEN
        ss:=relay_hosted.owner_passkey_session(origin,tag);
    ELSE
        ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    END IF;
    IF ss.verifier IS NULL OR NOT EXISTS
        (SELECT FROM relay_hosted.installations WHERE id=iid AND public_origin=origin) THEN RETURN '{"state":"denied"}'; END IF;
    IF device_rev IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('relay-source-copy:'||iid::text,0));
        PERFORM FROM relay_hosted.management_devices WHERE id=device AND installation_id=iid FOR SHARE;
    END IF;
    SELECT * INTO d FROM relay_hosted.management_devices WHERE id=device AND installation_id=iid AND owner_id=ss.user_id
        AND installation_epoch=ss.installation_epoch AND owner_epoch=ss.user_epoch;
    IF d.id IS NULL THEN RETURN '{"state":"conflict"}'; END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN '{"state":"denied"}'; END IF;
    SELECT * INTO c FROM relay_hosted.desktop_source_copies WHERE operation_id=op;
    IF FOUND THEN
        IF (c.installation_id,c.device_id,c.source_id,c.plan,c.verifier,c.commitment)<>(iid,device,source,spec,proof,payload)
            THEN RETURN '{"state":"conflict"}'; END IF;
        IF device_rev IS NOT NULL THEN
            RETURN CASE WHEN c.device_revision=device_rev AND c.cancelled_at IS NULL
                THEN '{"state":"applied"}'::jsonb ELSE '{"state":"conflict"}'::jsonb END;
        END IF;
        result:=CASE WHEN c.committed_at IS NOT NULL THEN 'committed'
            WHEN c.cancelled_at IS NOT NULL THEN 'cancelled'
            WHEN c.device_revision IS DISTINCT FROM d.revision OR c.expires_at<=stamp OR d.scope<>'connections.read'
                OR d.revoked_at IS NOT NULL OR coalesce(d.expires_at<=stamp,true) THEN 'expired'
            ELSE 'approved' END;
    ELSE
        IF d.scope<>'connections.read' OR d.revoked_at IS NOT NULL OR coalesce(d.expires_at<=stamp,true)
            OR (device_rev IS NOT NULL AND device_rev<>d.revision)
            OR EXISTS(SELECT FROM relay_hosted.connection_secret_slots WHERE installation_id=iid AND connection_id=source)
            OR EXISTS(SELECT FROM relay_hosted.static_source_provisions r WHERE r.installation_id=iid AND r.operation_id=op)
            OR EXISTS(SELECT FROM relay_hosted.desktop_source_copies f WHERE f.installation_id=iid AND f.source_id=source
                AND f.device_revision IS NOT NULL AND f.expires_at>stamp AND f.committed_at IS NULL AND f.cancelled_at IS NULL)
            THEN RETURN '{"state":"conflict"}'; END IF;
        IF device_rev IS NULL THEN
            result:='awaiting_approval';
        ELSE
            IF (SELECT count(*) FROM relay_hosted.desktop_source_copies f WHERE f.installation_id=iid
                AND f.device_revision IS NOT NULL AND f.expires_at>stamp AND f.committed_at IS NULL AND f.cancelled_at IS NULL)>=32
                THEN RETURN '{"state":"limit"}'; END IF;
            IF proof_credential IS NULL THEN RETURN '{"state":"fresh_required"}'; END IF;
            approval:=relay_hosted.owner_action_id(proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible);
            IF approval IS NOT NULL AND NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a
                WHERE (a.id,a.purpose,a.operation_id)=(approval,'desktop_copy',op)) THEN RETURN '{"state":"expired"}'; END IF;
            SELECT p.outcome,p.confirmer,p.verified_at INTO proof_result,confirmer,stamp
                FROM relay_hosted.confirm_owner_payment(ss,proof_credential,proof_revision,proof_counter,
                    proof_backup,proof_eligible,proof_deadline_ms) p;
            IF proof_result<>'verified' THEN RETURN jsonb_build_object('state',proof_result); END IF;
            IF d.expires_at<=stamp THEN RETURN '{"state":"conflict"}'; END IF;
            INSERT INTO relay_hosted.desktop_source_copies(operation_id,installation_id,device_id,source_id,plan,verifier,commitment,
                approved_at,expires_at,device_revision,confirmed_by_passkey_id,approval_id)
                VALUES(op,iid,device,source,spec,proof,payload,stamp,stamp+interval '10 minutes',device_rev,confirmer,approval);
            RETURN '{"state":"applied"}';
        END IF;
    END IF;
    RETURN jsonb_build_object('state',result,'device_label',d.label,'device_revision',d.revision::text,'plan',spec);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.apply_desktop_pool_review(origin text,tag bytea,op uuid,proof_credential bytea,proof_revision bigint,
    proof_counter bigint,proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; d relay_hosted.management_devices; r relay_hosted.desktop_pool_reviews;
    stamp timestamptz; confirmed uuid; outcome_code text; scope uuid; model_id text; deadline bigint; approval uuid;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT m.* INTO d FROM relay_hosted.management_devices m JOIN relay_hosted.desktop_pool_reviews v ON v.device_id=m.id
        JOIN relay_hosted.installations h ON h.id=m.installation_id AND h.public_origin=origin
        WHERE v.operation_id=op AND m.owner_id=ss.user_id AND m.installation_epoch=ss.installation_epoch
            AND m.owner_epoch=ss.user_epoch AND m.manage_pool FOR SHARE OF m;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO r FROM relay_hosted.desktop_pool_reviews v WHERE v.operation_id=op FOR UPDATE;
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    IF r.operation_id IS NULL OR d.revoked_at IS NOT NULL OR d.revision<>r.device_revision
        OR d.expires_at<=clock_timestamp() THEN RETURN 'conflict'; END IF;
    IF r.applied_at IS NOT NULL THEN RETURN 'applied'; END IF;
    IF r.expires_at<=clock_timestamp() THEN RETURN 'conflict'; END IF;

    IF proof_credential IS NOT NULL THEN
        IF proof_deadline_ms IS NULL THEN RETURN 'expired'; END IF;
        IF r.plan->>'action'='exclude' THEN
            PERFORM pg_advisory_xact_lock(hashtextextended('source-serving-operation:'||op::text,0));
        END IF;
        approval:=relay_hosted.owner_action_id(proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible);
        IF approval IS NOT NULL AND NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a
            WHERE (a.id,a.purpose,a.operation_id)=(approval,'desktop_pool',op)) THEN RETURN 'expired'; END IF;
        IF relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'expired'; END IF;
        PERFORM pg_advisory_xact_lock_shared(98653249,1);
        SELECT qualification_scope_ref INTO STRICT scope FROM relay_hosted.service_control WHERE installation_id=d.installation_id;
        FOR model_id IN SELECT DISTINCT i.model FROM relay_hosted.text_inventory i
            WHERE (i.scope_id,i.source_id)=(scope,r.source_id) ORDER BY i.model
        LOOP
            PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||scope::text||':'||model_id,0));
        END LOOP;
        IF r.plan->>'action'='include' THEN
            PERFORM FROM relay_hosted.text_model_rules m JOIN jsonb_array_elements(r.plan->'items') i ON m.id=(i->>'id')::uuid
                ORDER BY m.model,m.id FOR NO KEY UPDATE OF m;
        END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||r.source_id::text,0));
    END IF;
    IF r.expires_at<=clock_timestamp() OR r.plan IS DISTINCT FROM relay_hosted.desktop_pool_plan(d.installation_id,r.source_id)
        THEN RETURN 'conflict'; END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    deadline:=least(proof_deadline_ms,floor(extract(epoch FROM least(r.expires_at,d.expires_at))*1000)::bigint);
    SELECT p.outcome,p.confirmer,p.verified_at INTO outcome_code,confirmed,stamp
        FROM relay_hosted.confirm_owner_payment(ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,deadline) p;
    IF outcome_code<>'verified' THEN RETURN outcome_code; END IF;
    IF r.plan IS DISTINCT FROM relay_hosted.desktop_pool_plan(d.installation_id,r.source_id) THEN RETURN 'conflict'; END IF;
    IF r.plan->>'action'='exclude' THEN
        outcome_code:=relay_hosted.change_source_serving(origin,tag,r.source_id,op,(r.plan->>'source_revision')::bigint,
            'park',NULL,NULL,NULL,NULL,NULL,NULL,false);
        IF outcome_code<>'applied' THEN RETURN outcome_code; END IF;
    ELSE
        UPDATE relay_hosted.text_model_rules m SET admitted=true,revision=m.revision+1
            FROM jsonb_array_elements(r.plan->'items') i WHERE m.id=(i->>'id')::uuid;
    END IF;
    UPDATE relay_hosted.desktop_pool_reviews SET applied_at=stamp,confirmed_by_passkey_id=confirmed,approval_id=approval
        WHERE operation_id=op;
    RETURN 'applied';
END $$;
