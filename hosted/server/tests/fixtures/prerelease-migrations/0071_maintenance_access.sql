-- A normal pause keeps only the preceding qualification's customer access.
-- Its scope never becomes an admission scope, and a restore has no fallback.
CREATE FUNCTION relay_hosted.customer_access_scope(ctl relay_hosted.service_control)
RETURNS uuid LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE (ctl).mode
        WHEN 'qualification' THEN (ctl).qualification_scope_ref
        WHEN 'maintenance' THEN (
            SELECT q.id FROM relay_hosted.configuration_revisions m
            JOIN relay_hosted.configuration_revisions q ON q.revision=m.expected_revision
                AND q.mode='qualification' AND q.provider_id=m.provider_id
            WHERE m.revision=(ctl).revision AND m.mode='maintenance' AND m.confirmed_by_passkey_id IS NOT NULL)
        END
    WHERE (ctl).restore_operation IS NULL
$$;

DROP FUNCTION relay_hosted.customer_login_context(text,uuid,bytea,bigint,bigint);
CREATE FUNCTION relay_hosted.customer_login_context(origin text, provider uuid, config_tag bytea,
    expected_revision bigint, attempt_deadline_ms bigint, review_only boolean)
RETURNS TABLE(revision bigint, deadline_ms bigint)
LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT s.revision,d.deadline
    FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
    LEFT JOIN relay_hosted.configuration_revisions r ON r.id=s.qualification_scope_ref
    LEFT JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
    CROSS JOIN (SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint AS now_ms) t
    CROSS JOIN LATERAL (SELECT least(t.now_ms+180000,
        floor(extract(epoch FROM r.expires_at)*1000)::bigint,$5) AS deadline) d
    WHERE i.singleton AND i.public_origin=$1 AND i.setup_state='claimed' AND s.restore_operation IS NULL
        AND EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=$1)
        AND (($4 IS NULL AND $5 IS NULL) OR (s.revision=$4 AND $5 IS NOT NULL))
        AND d.deadline > t.now_ms AND octet_length($3)=32 AND $2 IS NOT NULL
        AND (s.mode IN ('setup','maintenance') OR (
            NOT $6 AND s.mode='qualification' AND r.mode='qualification' AND r.revision=s.revision
            AND p.id=$2 AND p.binding=$3))
$$;

DROP FUNCTION relay_hosted.finish_customer_login(text,uuid,text,text,bytea,bytea,bigint,bigint,bytea,uuid);
CREATE FUNCTION relay_hosted.finish_customer_login(origin text, provider uuid, iss text, client text,
    config_tag bytea, subject_tag bytea, expected bigint, deadline_ms bigint, session_tag bytea, instance uuid,
    review_only boolean)
RETURNS TABLE(result text, candidate_id uuid)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; epoch bigint; person uuid; space uuid; bound_space uuid;
    person_epoch bigint; scope uuid; scope_end timestamptz; stamp timestamptz;
BEGIN
    IF octet_length(config_tag)<>32 OR octet_length(subject_tag)<>32 OR octet_length(session_tag)<>32
        THEN RETURN; END IF;
    SELECT s.* INTO ctl FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.singleton AND i.public_origin=origin AND i.setup_state='claimed' AND s.revision=expected
            AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND OR NOT EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=origin)
        THEN RETURN; END IF;
    scope:=CASE WHEN NOT review_only THEN relay_hosted.customer_access_scope(ctl) END;
    SELECT q.workspace_id,r.expires_at INTO bound_space,scope_end FROM relay_hosted.qualification_subjects q
        JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
        JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
        WHERE q.scope_id=scope AND q.subject_digest=subject_tag
            AND (ctl.mode='qualification' OR (q.workspace_id IS NOT NULL AND r.expires_at>clock_timestamp()))
            AND p.id=provider AND p.issuer=iss AND p.client_id=client AND p.binding=config_tag FOR UPDATE OF q;
    IF NOT FOUND THEN
        IF ctl.mode NOT IN ('setup','maintenance') THEN RETURN; END IF;
        INSERT INTO relay_hosted.identity_providers (id,issuer,client_id,binding)
            VALUES (provider,iss,client,config_tag) ON CONFLICT DO NOTHING;
        PERFORM FROM relay_hosted.identity_providers WHERE id=provider AND issuer=iss AND client_id=client
            AND binding=config_tag FOR UPDATE;
        stamp:=clock_timestamp();
        IF NOT FOUND OR stamp>=to_timestamp(deadline_ms/1000.0) THEN RETURN; END IF;
        DELETE FROM relay_hosted.identity_candidates WHERE provider_id=provider AND expires_at<=stamp;
        SELECT id INTO candidate_id FROM relay_hosted.identity_candidates WHERE provider_id=provider AND subject_digest=subject_tag;
        IF NOT FOUND THEN
            IF (SELECT count(*) FROM relay_hosted.identity_candidates WHERE provider_id=provider)>=64 THEN RETURN; END IF;
            INSERT INTO relay_hosted.identity_candidates(provider_id,subject_digest,expires_at)
                VALUES(provider,subject_tag,stamp+interval '10 minutes') RETURNING id INTO candidate_id;
        END IF;
        result:='review'; RETURN NEXT; RETURN;
    END IF;
    SELECT e.user_id INTO person FROM relay_hosted.external_identities e WHERE e.provider_id=provider AND e.subject_digest=subject_tag;
    IF NOT FOUND THEN
        stamp:=clock_timestamp();
        IF ctl.mode<>'qualification' OR bound_space IS NOT NULL OR stamp>=scope_end
            OR stamp>=to_timestamp(deadline_ms/1000.0) THEN RETURN; END IF;
        person:=gen_random_uuid();
        INSERT INTO relay_hosted.users(id) VALUES(person);
        INSERT INTO relay_hosted.workspaces(owner_user_id) VALUES(person) RETURNING id INTO space;
        INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id) VALUES(provider,subject_tag,person);
        person_epoch:=1;
    ELSE
        SELECT w.id,u.authorization_epoch INTO space,person_epoch FROM relay_hosted.workspaces w
            JOIN relay_hosted.users u ON u.id=w.owner_user_id
            JOIN relay_hosted.external_identities e ON e.user_id=u.id AND e.provider_id=provider
            WHERE u.id=person AND u.disabled_at IS NULL AND e.subject_digest=subject_tag AND e.revoked_at IS NULL
              AND NOT EXISTS (SELECT FROM relay_hosted.admin_assignments a WHERE a.user_id=person) FOR UPDATE OF u,e;
        stamp:=clock_timestamp();
        IF NOT FOUND OR (bound_space IS NOT NULL AND bound_space<>space)
            OR stamp>=scope_end OR stamp>=to_timestamp(deadline_ms/1000.0) THEN RETURN; END IF;
    END IF;
    UPDATE relay_hosted.qualification_subjects SET workspace_id=space
        WHERE scope_id=scope AND subject_digest=subject_tag AND workspace_id IS NULL;
    SELECT i.authorization_epoch INTO STRICT epoch FROM relay_hosted.installations i WHERE i.id=ctl.installation_id;
    DELETE FROM relay_hosted.customer_sessions WHERE verifier IN
        (SELECT verifier FROM relay_hosted.customer_sessions WHERE user_id=person ORDER BY created_at DESC,verifier OFFSET 7);
    INSERT INTO relay_hosted.customer_sessions(verifier,scope_id,provider_id,subject_digest,user_id,workspace_id,
        installation_epoch,user_epoch,created_at,last_seen_at,expires_at,browser_instance)
        VALUES(session_tag,scope,provider,subject_tag,person,space,epoch,person_epoch,
            stamp,stamp,least(stamp+interval '8 hours',scope_end),instance);
    result:='signed_in'; RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_account(origin text, provider uuid, config_tag bytea, session_tag bytea)
RETURNS TABLE(workspace_id uuid,available bigint,reserved bigint)
LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    UPDATE relay_hosted.customer_sessions ss SET last_seen_at=clock_timestamp()
    FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.configuration_revisions r ON r.id=relay_hosted.customer_access_scope(s)
    JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
    JOIN relay_hosted.qualification_subjects q ON q.scope_id=r.id
    JOIN relay_hosted.external_identities e ON e.provider_id=p.id AND e.subject_digest=q.subject_digest
    JOIN relay_hosted.users u ON u.id=e.user_id JOIN relay_hosted.wallets w ON w.workspace_id=q.workspace_id
    WHERE ss.verifier=session_tag AND ss.scope_id=q.scope_id AND ss.workspace_id=w.workspace_id AND ss.user_id=u.id
        AND ss.provider_id=p.id AND ss.subject_digest=q.subject_digest AND p.id=provider AND p.binding=config_tag
        AND i.public_origin=origin AND i.authorization_epoch=ss.installation_epoch
        AND u.disabled_at IS NULL AND e.revoked_at IS NULL AND u.authorization_epoch=ss.user_epoch
        AND ss.expires_at>clock_timestamp() AND r.expires_at>clock_timestamp()
        AND ss.last_seen_at>clock_timestamp()-interval '30 minutes'
    RETURNING ss.workspace_id,w.available_micro_usd,w.reserved_micro_usd
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_authority(origin text, provider uuid, binding bytea, token bytea, writing boolean)
RETURNS relay_hosted.customer_sessions LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE session_row relay_hosted.customer_sessions;
BEGIN
    PERFORM FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=origin AND s.mode IN ('qualification','maintenance') AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT ss.* INTO session_row FROM relay_hosted.customer_sessions ss
        JOIN relay_hosted.users u ON u.id=ss.user_id
        JOIN relay_hosted.external_identities e ON e.user_id=u.id AND e.provider_id=ss.provider_id
        WHERE ss.verifier=token AND e.subject_digest=ss.subject_digest FOR SHARE OF u,e;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF writing THEN
        PERFORM FROM relay_hosted.workspaces w WHERE w.id=session_row.workspace_id FOR NO KEY UPDATE;
    END IF;
    PERFORM FROM relay_hosted.customer_account(origin,provider,binding,token);
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN session_row;
END $$;

-- Call only after key_authority pins the installation and scope. Read/withdrawal
-- authority is not permission to start another sale or issue another key.
CREATE FUNCTION relay_hosted.customer_effects_open(scope uuid)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT EXISTS (SELECT FROM relay_hosted.service_control s WHERE s.mode='qualification'
        AND s.qualification_scope_ref=scope AND s.restore_operation IS NULL)
$$;

-- Unaccepted quotes are reviews, not obligations. Pin them to the active
-- qualification so a quote left open across a pause cannot start a new sale.
ALTER TABLE relay_hosted.checkout_quotes ADD COLUMN scope_id uuid REFERENCES relay_hosted.configuration_revisions;

CREATE OR REPLACE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea)
RETURNS TABLE(outcome text, summary jsonb) LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys; until_at timestamptz; stamp timestamptz;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.issue_operation=op;
    IF FOUND THEN
        IF k.label=name AND k.replaces IS NOT DISTINCT FROM original AND k.requested_expiry IS NOT DISTINCT FROM requested THEN
            outcome:='existing'; summary:=relay_hosted.key_summary(k,ss.scope_id);
        ELSE outcome:='conflict'; END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    SELECT r.expires_at INTO STRICT until_at FROM relay_hosted.configuration_revisions r WHERE r.id=ss.scope_id;
    IF original IS NOT NULL THEN
        SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=original;
        IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
        IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
            OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
            outcome:='conflict'; RETURN NEXT; RETURN;
        END IF;
        until_at:=least(until_at,k.expires_at);
    END IF;
    stamp:=clock_timestamp();
    IF requested IS NOT NULL THEN
        IF requested<=extract(epoch FROM stamp) OR requested>extract(epoch FROM until_at) THEN
            outcome:='expiry'; RETURN NEXT; RETURN;
        END IF;
        until_at:=to_timestamp(requested);
    END IF;
    IF until_at<=stamp THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.scope_id=ss.scope_id
        AND x.user_epoch=ss.user_epoch)>=32 THEN
        outcome:='limit'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,replaces,requested_expiry,verifier,
        user_epoch,installation_epoch,created_at,expires_at)
        VALUES(new_id,ss.workspace_id,ss.scope_id,op,name,original,requested,new_verifier,
            ss.user_epoch,ss.installation_epoch,stamp,until_at) RETURNING * INTO k;
    outcome:='issued'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_checkout_methods(origin text,provider uuid,binding bytea,token bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN RETURN '[]'::jsonb; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('id',m.id,'label',m.label,
        'min_credit_micro_usd',(m.min_credit_minor::bigint*10000)::text,
        'max_credit_micro_usd',(m.max_credit_minor::bigint*10000)::text,'custom_amount',m.custom_amount,
        'quick_credit_micro_usd',to_jsonb(ARRAY(SELECT (a::bigint*10000)::text
            FROM unnest(m.quick_amounts) WITH ORDINALITY AS choice(a,n) GROUP BY a ORDER BY min(n)))
        ) ORDER BY m.position,m.id),'[]')
        FROM (SELECT * FROM relay_hosted.checkout_methods WHERE disabled_at IS NULL AND relay_hosted.local_checkout(origin)
            ORDER BY position,id LIMIT 16) m);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.quote_checkout(origin text,provider uuid,binding bytea,token bytea,method uuid,credit bigint)
RETURNS TABLE(outcome text,payload jsonb) LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; m relay_hosted.checkout_methods; q relay_hosted.checkout_quotes;
    stamp timestamptz;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO m FROM relay_hosted.checkout_methods x WHERE x.id=method AND x.disabled_at IS NULL
        AND relay_hosted.local_checkout(origin) FOR SHARE;
    IF NOT FOUND THEN outcome:='unavailable'; RETURN NEXT; RETURN; END IF;
    IF credit%10000<>0 OR credit/10000 NOT BETWEEN m.min_credit_minor AND m.max_credit_minor
        OR NOT (m.custom_amount OR credit/10000=ANY(m.quick_amounts))
        THEN outcome:='amount'; RETURN NEXT; RETURN; END IF;
    stamp:=clock_timestamp();
    DELETE FROM relay_hosted.checkout_quotes x WHERE x.workspace_id=ss.workspace_id
        AND (x.expires_at<=stamp OR x.scope_id IS DISTINCT FROM ss.scope_id);
    SELECT * INTO q FROM relay_hosted.checkout_quotes x
        WHERE x.workspace_id=ss.workspace_id AND x.method_id=m.id AND x.credit_minor=credit/10000;
    IF NOT FOUND THEN
        IF (SELECT count(*) FROM relay_hosted.checkout_quotes x WHERE x.workspace_id=ss.workspace_id)>=16
            THEN outcome:='quote_limit'; RETURN NEXT; RETURN; END IF;
        INSERT INTO relay_hosted.checkout_quotes(workspace_id,method_id,credit_minor,expires_at,scope_id)
            VALUES(ss.workspace_id,m.id,credit/10000,stamp+interval '5 minutes',ss.scope_id) RETURNING * INTO q;
    END IF;
    outcome:='ready';
    payload:=jsonb_build_object('id',q.id,'method_id',m.id,'currency','USD','credit_micro_usd',credit::text,
        'payable_minor',(q.credit_minor+m.fee_minor)::text,'fee_minor',m.fee_minor::text,
        'expires_at_s',floor(extract(epoch FROM q.expires_at))::bigint);
    RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.confirm_checkout(origin text,provider uuid,binding bytea,token bytea,quote uuid,op uuid)
RETURNS TABLE(outcome text,payload jsonb) LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; m relay_hosted.checkout_methods;
    q relay_hosted.checkout_quotes; i relay_hosted.payment_intents; slots integer; capacity smallint;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO i FROM relay_hosted.payment_intents x WHERE x.workspace_id=ss.workspace_id AND x.operation_id=op;
    IF FOUND THEN
        IF i.quote_id<>quote OR i.checkout_method_id IS NULL THEN outcome:='conflict';
        ELSE
            outcome:='accepted';
            SELECT relay_hosted.checkout_summary(i,mth.label,j.id) INTO payload FROM relay_hosted.checkout_methods mth
                LEFT JOIN relay_hosted.journal_transactions j ON j.payment_id=i.id WHERE mth.id=i.checkout_method_id;
        END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    IF EXISTS (SELECT FROM relay_hosted.payment_intents x WHERE x.workspace_id=ss.workspace_id AND x.quote_id=quote)
        THEN outcome:='conflict'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO q FROM relay_hosted.checkout_quotes x WHERE x.workspace_id=ss.workspace_id AND x.id=quote;
    IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO m FROM relay_hosted.checkout_methods x WHERE x.id=q.method_id AND x.disabled_at IS NULL
        AND relay_hosted.local_checkout(origin) FOR SHARE;
    IF NOT FOUND THEN outcome:='unavailable'; RETURN NEXT; RETURN; END IF;
    SELECT open_limit INTO STRICT capacity FROM relay_hosted.checkout_policy FOR SHARE;
    PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=ss.workspace_id FOR NO KEY UPDATE;
    IF ss.expires_at<=clock_timestamp() OR NOT EXISTS (SELECT FROM relay_hosted.configuration_revisions r
        WHERE r.id=ss.scope_id AND r.expires_at>clock_timestamp())
        THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF q.expires_at<=clock_timestamp() OR q.scope_id IS DISTINCT FROM ss.scope_id
        THEN outcome:='expired'; RETURN NEXT; RETURN; END IF;
    SELECT count(*)::integer INTO slots FROM relay_hosted.payment_intents x
        WHERE x.workspace_id=ss.workspace_id AND x.invoice_closed_at IS NULL
        AND NOT EXISTS (SELECT FROM relay_hosted.journal_transactions j WHERE j.payment_id=x.id);
    IF slots>=capacity THEN
        outcome:='invoice_limit'; payload:=jsonb_build_object('open_count',slots,'open_limit',capacity);
        RETURN NEXT; RETURN;
    END IF;
    INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
        checkout_method_id,quoted_currency,quoted_amount_minor,credit_micro_usd,created_at)
        VALUES(ss.workspace_id,op,q.id,m.merchant_binding_id,m.id,'USD',q.credit_minor+m.fee_minor,
            q.credit_minor::bigint*10000,clock_timestamp()) RETURNING * INTO i;
    DELETE FROM relay_hosted.checkout_quotes x WHERE x.id=q.id;
    outcome:='accepted'; payload:=relay_hosted.checkout_summary(i,m.label,NULL);
    RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_status(origin text,kid uuid,proof bytea,rid uuid)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT relay_hosted.text_receipt(r) FROM relay_hosted.text_requests r
    JOIN relay_hosted.customer_keys k ON k.id=r.key_id AND k.workspace_id=r.workspace_id
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=k.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id AND q.id=relay_hosted.customer_access_scope(s)
    JOIN relay_hosted.qualification_subjects a ON a.scope_id=q.id AND a.workspace_id=k.workspace_id
    JOIN relay_hosted.external_identities e ON e.provider_id=q.provider_id AND e.subject_digest=a.subject_digest
    JOIN relay_hosted.workspaces w ON w.id=k.workspace_id AND w.owner_user_id=e.user_id
    JOIN relay_hosted.users u ON u.id=e.user_id AND u.authorization_epoch=k.user_epoch
    WHERE r.id=rid AND k.id=kid AND k.verifier=proof AND k.revoked_at IS NULL
        AND u.disabled_at IS NULL AND e.revoked_at IS NULL
        AND k.expires_at>statement_timestamp() AND q.expires_at>statement_timestamp()
$$;

DROP FUNCTION relay_hosted.customer_wallet(text,uuid,bytea,bytea);
CREATE FUNCTION relay_hosted.customer_wallet(origin text,provider uuid,binding bytea,token bytea)
RETURNS TABLE(workspace_id uuid,available bigint,reserved bigint,refund_reserved bigint,mode text)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN; END IF;
    RETURN QUERY SELECT w.workspace_id,w.available_micro_usd,w.reserved_micro_usd,w.refund_reserved_micro_usd,
        CASE WHEN relay_hosted.customer_effects_open(ss.scope_id) THEN 'qualification' ELSE 'maintenance' END
        FROM relay_hosted.wallets w WHERE w.workspace_id=ss.workspace_id;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.customer_access_scope(relay_hosted.service_control),
    relay_hosted.customer_effects_open(uuid),relay_hosted.customer_wallet(text,uuid,bytea,bytea),
    relay_hosted.customer_login_context(text,uuid,bytea,bigint,bigint,boolean),
    relay_hosted.finish_customer_login(text,uuid,text,text,bytea,bytea,bigint,bigint,bytea,uuid,boolean)
    FROM PUBLIC;
