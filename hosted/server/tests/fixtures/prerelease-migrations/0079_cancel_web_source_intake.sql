ALTER TABLE relay_hosted.web_source_intakes
    ADD COLUMN cancelled_at timestamptz,
    DROP CONSTRAINT web_source_intakes_check,
    ADD CONSTRAINT web_source_intakes_outcome CHECK (
        (committed_at IS NULL AND cancelled_at IS NULL
            AND session_tag IS NOT NULL AND verifier_digest IS NOT NULL AND payload_mac IS NOT NULL)
        OR (((committed_at IS NOT NULL AND cancelled_at IS NULL AND committed_at <= expires_at)
            OR (cancelled_at IS NOT NULL AND committed_at IS NULL AND cancelled_at < expires_at))
            AND session_tag IS NULL AND verifier_digest IS NULL AND payload_mac IS NULL)
    );

CREATE OR REPLACE FUNCTION relay_hosted.web_source_receipt(origin text,tag bytea,op uuid)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; receipt relay_hosted.web_source_intakes;
    stamp timestamptz;
BEGIN
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('web-source-intake:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    SELECT * INTO receipt FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.operation_id,w.actor)=(iid,op,sess.user_id);
    RETURN CASE WHEN receipt.committed_at IS NOT NULL THEN
            jsonb_build_object('state','saved','operation_id',op,'source_id',receipt.source_id)
        WHEN receipt.cancelled_at IS NOT NULL THEN jsonb_build_object('state','cancelled','operation_id',op)
        WHEN receipt.expires_at>stamp THEN jsonb_build_object('state','pending','operation_id',op)
        ELSE jsonb_build_object('state','not_saved','operation_id',op) END;
END $$;

CREATE FUNCTION relay_hosted.cancel_web_source(origin text,tag bytea,op uuid)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; stamp timestamptz;
BEGIN
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    -- Use the same fence as finish_web_source, after acquiring the owner lock.
    PERFORM pg_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    UPDATE relay_hosted.web_source_intakes w
        SET cancelled_at=stamp,session_tag=NULL,verifier_digest=NULL,payload_mac=NULL
        WHERE (w.installation_id,w.operation_id,w.actor)=(iid,op,sess.user_id)
        AND w.committed_at IS NULL AND w.cancelled_at IS NULL AND w.expires_at>stamp;
    RETURN relay_hosted.web_source_receipt(origin,tag,op);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.cancel_web_source(text,bytea,uuid) FROM PUBLIC;
