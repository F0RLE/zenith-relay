-- A correction has its own content revision. Publication, audience, expiry and
-- per-recipient read markers stay pinned to the original delivery.
CREATE TABLE relay_hosted.service_notice_corrections (
    notice_id uuid NOT NULL REFERENCES relay_hosted.service_notices(id) ON DELETE CASCADE,
    revision integer NOT NULL CHECK (revision > 1),
    title text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 120),
    message text NOT NULL CHECK (char_length(message) BETWEEN 1 AND 4000),
    corrected_at timestamptz NOT NULL,
    PRIMARY KEY (notice_id,revision)
);

ALTER TABLE relay_hosted.service_notice_operations DROP CONSTRAINT service_notice_operations_action_check,
    ADD CONSTRAINT service_notice_operations_action_check CHECK (action IN ('save','discard','publish','amend','retract'));

CREATE OR REPLACE FUNCTION relay_hosted.change_service_notice(origin text, tag bytea, nid uuid, op uuid, expected integer, verb text, heading text, body text) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control; ss relay_hosted.admin_sessions; stamp timestamptz;
    prior relay_hosted.service_notice_operations; note relay_hosted.service_notices; digest bytea;
    audience uuid[]; scope_until timestamptz;
BEGIN
    IF nid IS NULL OR nid='00000000-0000-0000-0000-000000000000' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected NOT BETWEEN 0 AND 2147483646 OR verb IS NULL OR (expected=0 AND verb<>'save')
        OR (verb IN ('save','amend') AND (heading IS NULL OR body IS NULL OR char_length(heading) NOT BETWEEN 1 AND 120
            OR char_length(body) NOT BETWEEN 1 AND 4000 OR btrim(heading)='' OR btrim(body)=''))
        OR (verb NOT IN ('save','amend') AND (verb NOT IN ('publish','discard','retract') OR heading IS NOT NULL OR body IS NOT NULL))
        THEN RETURN 'invalid'; END IF;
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
    ELSIF NOT FOUND OR note.revision<>expected OR note.suspension_operation IS NOT NULL
        OR note.publication_plan_id IS NOT NULL OR note.expires_at<=stamp
        OR (note.published_at IS NOT NULL)<>(verb IN ('amend','retract')) THEN
        RETURN 'conflict';
    ELSIF verb='amend' THEN
        INSERT INTO relay_hosted.service_notice_corrections(notice_id,revision,title,message,corrected_at)
            VALUES(nid,expected+1,heading,body,stamp);
        UPDATE relay_hosted.service_notices SET revision=expected+1 WHERE id=nid;
    ELSIF verb='save' THEN
        UPDATE relay_hosted.service_notices SET title=heading,message=body,revision=expected+1,updated_at=stamp WHERE id=nid;
    ELSIF verb IN ('discard','retract') THEN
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
        INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
            SELECT nid,w.id,w.owner_user_id FROM relay_hosted.workspaces w WHERE w.id=ANY(audience) ORDER BY w.id;
        UPDATE relay_hosted.service_notices SET revision=expected+1,updated_at=stamp,published_at=stamp,
            expires_at=stamp+interval '720 hours',scope_id=ctl.qualification_scope_ref,
            recipient_count=cardinality(audience) WHERE id=nid;
    END IF;
    INSERT INTO relay_hosted.service_notice_operations(operation_id,actor_id,notice_id,action,expected_revision,content_digest,applied_at)
        VALUES(op,ss.user_id,nid,verb,expected,digest,stamp);
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_service_notices(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',n.id,'revision',n.revision,'title',coalesce(c.title,n.title),'message',coalesce(c.message,n.message),
        'published_at_ms',floor(extract(epoch FROM n.published_at)*1000)::bigint,'recipient_count',n.recipient_count)
        || jsonb_strip_nulls(jsonb_build_object(
            'draft_at_ms',CASE WHEN n.published_at IS NULL THEN floor(extract(epoch FROM n.updated_at)*1000)::bigint END,
            'edited_at_ms',floor(extract(epoch FROM c.corrected_at)*1000)::bigint,
            'pending_plan',CASE WHEN p.id IS NOT NULL THEN jsonb_build_object('id',p.id,'revision',p.basis_revision::text) END))
        || relay_hosted.model_notice_fields(n) ORDER BY n.published_at IS NOT NULL,n.updated_at DESC,n.id)
        FROM relay_hosted.service_notices n
        LEFT JOIN relay_hosted.service_notice_corrections c ON (c.notice_id,c.revision)=(n.id,n.revision)
        LEFT JOIN relay_hosted.text_publication_plans p ON p.id=n.publication_plan_id
            AND n.publication_event='announced' AND p.resolution IS NULL AND p.effective_at>statement_timestamp()
        WHERE n.expires_at IS NULL OR n.expires_at>statement_timestamp()),'[]'));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_service_notices(origin text, provider uuid, binding bytea, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,tag) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',coalesce((SELECT jsonb_agg(jsonb_build_object(
        'id',n.id,'title',coalesce(c.title,n.title),'message',coalesce(c.message,n.message),'read',inbox.read_at IS NOT NULL,
        'published_at_ms',floor(extract(epoch FROM n.published_at)*1000)::bigint)
        || CASE WHEN c.notice_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
            'edited_at_ms',floor(extract(epoch FROM c.corrected_at)*1000)::bigint) END
        || relay_hosted.model_notice_fields(n)
        ORDER BY n.published_at DESC,n.id)
        FROM relay_hosted.customer_sessions sess JOIN relay_hosted.service_notice_inbox inbox
            ON inbox.workspace_id=space AND inbox.user_id=sess.user_id
        JOIN relay_hosted.service_notices n ON n.id=inbox.notice_id
            AND (n.scope_id=sess.scope_id OR n.publication_plan_id IS NOT NULL)
        LEFT JOIN relay_hosted.service_notice_corrections c ON (c.notice_id,c.revision)=(n.id,n.revision)
        WHERE sess.verifier=tag AND n.expires_at>clock_timestamp()),'[]'));
END $$;
