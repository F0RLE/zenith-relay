CREATE TABLE relay_hosted.owner_action_approvals (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES relay_hosted.admin_assignments,
    session_tag bytea CHECK (octet_length(session_tag)=32),
    purpose text NOT NULL CHECK (char_length(purpose) BETWEEN 1 AND 64),
    operation_id uuid,
    method text NOT NULL CHECK (method IN ('totp','recent_sign_in')),
    expires_at timestamptz NOT NULL,
    consumed_at timestamptz,
    CHECK ((consumed_at IS NULL)=(session_tag IS NOT NULL)),
    CHECK (consumed_at<expires_at)
);
CREATE INDEX owner_action_pending ON relay_hosted.owner_action_approvals(owner_id,expires_at)
    WHERE consumed_at IS NULL;
CREATE INDEX owner_action_receipt ON relay_hosted.owner_action_approvals(purpose,operation_id)
    WHERE operation_id IS NOT NULL AND consumed_at IS NOT NULL;

CREATE FUNCTION relay_hosted.owner_action_context(origin text,tag bytea)
RETURNS TABLE(owner_id uuid,factor_id uuid,deadline_ms bigint,recent_sign_in boolean)
LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT s.user_id,f.id,floor(extract(epoch FROM statement_timestamp())*1000)::bigint+180000,
        s.credential_id IS NOT NULL AND s.created_at>statement_timestamp()-interval '5 minutes'
    FROM relay_hosted.owner_passkey_session(origin,tag) s
    LEFT JOIN relay_hosted.owner_totp_factors f ON f.owner_id=s.user_id
    WHERE s.verifier IS NOT NULL
$$;

-- The HTTP verifier binds this private approval to a stored command and verifies
-- the code. PostgreSQL checks the session, factor revision and code replay
-- across workers before the approval can be used.
CREATE FUNCTION relay_hosted.issue_owner_action(origin text,tag bytea,owner uuid,approval_id uuid,
    deadline_ms bigint,factor uuid,step bigint,action_name text,operation uuid)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; stamp timestamptz; stamp_ms bigint; until_at timestamptz; proof_method text;
BEGIN
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL OR sess.user_id IS DISTINCT FROM owner THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    stamp_ms:=floor(extract(epoch FROM stamp)*1000)::bigint;
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF deadline_ms IS NULL OR deadline_ms<=stamp_ms OR deadline_ms>stamp_ms+180000
        THEN RETURN 'expired'; END IF;
    until_at:=to_timestamp(deadline_ms::double precision/1000);
    DELETE FROM relay_hosted.owner_action_approvals a
        WHERE a.owner_id=owner AND a.consumed_at IS NULL AND a.expires_at<=stamp;
    IF factor IS NOT NULL THEN
        UPDATE relay_hosted.owner_totp_factors f SET last_step=step WHERE f.owner_id=owner AND f.id=factor
            AND step>f.last_step AND step BETWEEN floor(extract(epoch FROM stamp)/30)::bigint-1
                AND floor(extract(epoch FROM stamp)/30)::bigint+1;
        IF NOT FOUND THEN RETURN 'invalid_code'; END IF;
        proof_method:='totp';
    ELSE
        IF step IS NOT NULL OR EXISTS (SELECT FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=owner)
            THEN RETURN 'expired'; END IF;
        IF sess.credential_id IS NULL THEN RETURN 'totp_required'; END IF;
        until_at:=least(until_at,sess.created_at+interval '5 minutes');
        IF until_at<=stamp THEN RETURN 'sign_in_required'; END IF;
        proof_method:='recent_sign_in';
    END IF;
    INSERT INTO relay_hosted.owner_action_approvals(id,owner_id,session_tag,purpose,operation_id,method,expires_at)
        VALUES(approval_id,owner,tag,action_name,operation,proof_method,until_at);
    RETURN 'issued';
END $$;

-- Preserve the internal SQL ABI for the business procedures and historical
-- receipts. With no WebAuthn metadata the bytes identify a private approval,
-- not a credential. No browser route submits a legacy assertion here.
ALTER FUNCTION relay_hosted.confirm_owner_payment(relay_hosted.admin_sessions,bytea,bigint,bigint,boolean,boolean,bigint)
    RENAME TO confirm_owner_legacy_passkey;

CREATE FUNCTION relay_hosted.owner_action_id(credential bytea,revision bigint,counter bigint,
    backup boolean,eligible boolean)
RETURNS uuid LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT CASE WHEN octet_length(credential)=16 AND num_nonnulls(revision,counter,backup,eligible)=0
        THEN encode(credential,'hex')::uuid END
$$;

CREATE FUNCTION relay_hosted.confirm_owner_payment(sess relay_hosted.admin_sessions,credential bytea,
    expected_revision bigint,counter bigint,backup boolean,eligible boolean,deadline_ms bigint,
    OUT outcome text,OUT confirmer uuid,OUT verified_at timestamptz)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE approval_id uuid; stamp_ms bigint;
BEGIN
    approval_id:=relay_hosted.owner_action_id(credential,expected_revision,counter,backup,eligible);
    IF approval_id IS NULL THEN
        SELECT p.outcome,p.confirmer,p.verified_at INTO outcome,confirmer,verified_at
            FROM relay_hosted.confirm_owner_legacy_passkey(sess,credential,expected_revision,counter,backup,eligible,deadline_ms) p;
        RETURN;
    END IF;
    verified_at:=clock_timestamp();
    stamp_ms:=floor(extract(epoch FROM verified_at)*1000)::bigint;
    IF sess.verifier IS NULL OR sess.expires_at<=verified_at OR sess.last_seen_at<=verified_at-interval '20 minutes' THEN
        outcome:='denied';
    ELSIF deadline_ms IS NULL OR deadline_ms<=stamp_ms OR deadline_ms>stamp_ms+180000 THEN
        outcome:='expired';
    ELSE
        UPDATE relay_hosted.owner_action_approvals a SET session_tag=NULL,consumed_at=verified_at
            WHERE a.id=approval_id AND a.owner_id=sess.user_id AND a.session_tag=sess.verifier
                AND a.consumed_at IS NULL AND a.expires_at>verified_at;
        outcome:=CASE WHEN FOUND THEN 'verified' ELSE 'expired' END;
    END IF;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.lock_supply_signer(actor uuid,credential bytea)
RETURNS boolean LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
BEGIN
    IF octet_length(credential)=16 AND EXISTS (
        SELECT FROM relay_hosted.owner_action_approvals a WHERE a.id=encode(credential,'hex')::uuid
            AND a.owner_id=actor AND a.consumed_at IS NULL AND a.expires_at>clock_timestamp()
        FOR NO KEY UPDATE
    ) THEN RETURN true; END IF;
    RETURN (SELECT true FROM relay_hosted.admin_credentials k
        WHERE k.user_id=actor AND k.credential_id=credential AND k.revoked_at IS NULL FOR NO KEY UPDATE);
END $$;

REVOKE ALL ON TABLE relay_hosted.owner_action_approvals FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.owner_action_context(text,bytea),
    relay_hosted.issue_owner_action(text,bytea,uuid,uuid,bigint,uuid,bigint,text,uuid),
    relay_hosted.owner_action_id(bytea,bigint,bigint,boolean,boolean),
    relay_hosted.confirm_owner_payment(relay_hosted.admin_sessions,bytea,bigint,bigint,boolean,boolean,bigint) FROM PUBLIC;
