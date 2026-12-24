-- Amount preferences belong to the installation. Saving them does not
-- authorize a merchant, publish a method, issue an invoice or credit a wallet.
CREATE OR REPLACE FUNCTION relay_hosted.owner_checkout_builder(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE sandbox boolean := relay_hosted.local_checkout(origin);
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT jsonb_build_object('revision',b.revision::text,'draft',b.draft,
        'editable',sandbox,'draft_editable',sandbox OR origin LIKE 'https://%',
        'checked_until_s',floor(extract(epoch FROM b.checked_until))::bigint,
        'eligible_count',CASE WHEN b.checked_until>statement_timestamp() THEN availability.eligible END,
        'methods_without_amounts',availability.omitted,'published_open_limit',p.open_limit,
        'adapters',CASE WHEN sandbox THEN coalesce((SELECT jsonb_agg(
            jsonb_build_object('id',a.binding_id,'label',a.label,'methods',a.methods) ORDER BY a.label,a.binding_id)
            FROM relay_hosted.checkout_adapter_profiles a),'[]') ELSE '[]' END,
        'published',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'id',m.id,'label',m.label,'fee_payer',m.fee_payer,'processing_fee_minor',m.fee_minor+m.merchant_fee_minor)
            ORDER BY m.position,m.id) FROM relay_hosted.checkout_methods m WHERE m.disabled_at IS NULL AND sandbox),'[]'))
        FROM relay_hosted.checkout_builder b JOIN relay_hosted.checkout_policy p USING (singleton)
        CROSS JOIN LATERAL (
            SELECT count(*) FILTER (WHERE m.eligible) eligible,
                coalesce(jsonb_agg(jsonb_build_object('binding_id',m.binding_id,'code',m.method_code)
                    ORDER BY m.display_order) FILTER (WHERE NOT m.eligible),'[]') omitted
            FROM relay_hosted.checkout_draft_methods(b.draft) m
        ) availability);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_checkout_builder(origin text, tag bytea, op uuid, expected bigint,
    verb text, draft_input jsonb, target uuid, proof_credential bytea, proof_revision bigint,
    proof_counter bigint, proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE b relay_hosted.checkout_builder; prior relay_hosted.checkout_builder_operations;
    ss relay_hosted.admin_sessions; stamp timestamptz; fingerprint bytea; retired relay_hosted.checkout_methods;
    proof_result text; confirmed uuid; approval uuid;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL
        OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR verb IS NULL OR verb NOT IN ('save','check','publish','disable')
        OR (verb='save')<>(draft_input IS NOT NULL) OR (verb='disable')<>(target IS NOT NULL)
        THEN RETURN 'invalid'; END IF;
    IF NOT relay_hosted.local_checkout(origin) AND NOT coalesce(
        origin LIKE 'https://%' AND verb='save' AND draft_input->'connections'='[]'::jsonb
            AND draft_input->'methods'='[]'::jsonb,false) THEN RETURN 'unavailable'; END IF;
    SELECT * INTO STRICT b FROM relay_hosted.checkout_builder FOR UPDATE;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    fingerprint:=sha256(convert_to(jsonb_build_array(draft_input,target)::text,'UTF8'));
    SELECT * INTO prior FROM relay_hosted.checkout_builder_operations WHERE operation_id=op;
    IF FOUND THEN
        IF (ss.user_id,expected,verb,fingerprint)=(prior.actor_id,prior.expected_revision,prior.action,prior.digest)
            THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF b.revision<>expected THEN RETURN 'conflict'; END IF;
    IF verb='publish' AND (b.checked_until IS NULL OR b.checked_until<=stamp) THEN RETURN 'check_required'; END IF;
    IF verb='disable' THEN
        SELECT * INTO retired FROM relay_hosted.checkout_methods WHERE id=target AND disabled_at IS NULL FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN 'conflict'; END IF;
    END IF;
    IF verb IN ('publish','disable') THEN
        IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
        SELECT p.outcome,p.confirmer,p.verified_at,p.approval_id INTO proof_result,confirmed,stamp,approval
            FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
                proof_backup,proof_eligible,proof_deadline_ms,'payment_method',op) p;
        IF proof_result<>'verified' THEN RETURN proof_result; END IF;
        IF verb='publish' AND b.checked_until<=stamp THEN RETURN 'check_required'; END IF;
    END IF;
    IF verb='save' THEN
        IF NOT relay_hosted.valid_checkout_draft(draft_input) THEN RETURN 'invalid'; END IF;
        UPDATE relay_hosted.checkout_builder SET draft=draft_input,revision=revision+1,checked_until=NULL;
    ELSIF verb='check' THEN
        IF NOT relay_hosted.valid_checkout_draft(b.draft) THEN RETURN 'invalid'; END IF;
        UPDATE relay_hosted.checkout_builder SET checked_until=stamp+interval '10 minutes';
    ELSIF verb='publish' THEN
        PERFORM relay_hosted.publish_checkout(b.draft,stamp);
        UPDATE relay_hosted.checkout_builder SET revision=revision+1,checked_until=NULL;
    ELSE
        UPDATE relay_hosted.checkout_methods SET disabled_at=stamp WHERE id=target;
        UPDATE relay_hosted.checkout_builder SET revision=revision+1,checked_until=NULL,
            draft=jsonb_set(b.draft,'{methods}',coalesce((SELECT jsonb_agg(s.item ORDER BY s.n)
                FROM jsonb_array_elements(b.draft->'methods') WITH ORDINALITY s(item,n)
                WHERE (s.item->>'binding_id',(s.item->>'code') COLLATE "C")
                    <>(retired.merchant_binding_id::text,retired.method_code)),'[]'));
    END IF;
    INSERT INTO relay_hosted.checkout_builder_operations(operation_id,actor_id,expected_revision,action,digest,
        target_method,publication,applied_at,confirmed_by_passkey_id,approval_id)
        VALUES(op,ss.user_id,expected,verb,fingerprint,target,CASE WHEN verb='publish' THEN b.draft END,stamp,confirmed,approval);
    RETURN 'applied';
END $$;
