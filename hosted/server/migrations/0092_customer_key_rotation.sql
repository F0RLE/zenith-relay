-- A key keeps its ID, policy, request history and monthly accounting. Keep the
-- operation chain for masked recovery, never an old verifier or plaintext.
CREATE TABLE relay_hosted.customer_key_rotations (
    workspace_id uuid NOT NULL,
    key_id uuid NOT NULL,
    operation_id uuid NOT NULL,
    previous_operation uuid NOT NULL,
    rotated_at timestamptz NOT NULL,
    PRIMARY KEY (workspace_id, operation_id),
    UNIQUE (workspace_id, previous_operation),
    FOREIGN KEY (workspace_id, key_id) REFERENCES relay_hosted.customer_keys(workspace_id, id),
    CHECK (operation_id <> previous_operation)
);
CREATE INDEX customer_key_rotation_time ON relay_hosted.customer_key_rotations(key_id, rotated_at);
REVOKE ALL ON relay_hosted.customer_key_rotations FROM PUBLIC;

-- An exact operation lookup echoes the requested operation, even after another
-- rotation. The ordinary list always returns the current operation for CAS.
CREATE FUNCTION relay_hosted.customer_key_for_operation(space uuid, op uuid)
    RETURNS relay_hosted.customer_keys
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT k.* FROM relay_hosted.customer_keys k
    WHERE k.workspace_id=space AND (k.issue_operation=op OR k.id=(
        SELECT r.key_id FROM relay_hosted.customer_key_rotations r
        WHERE r.workspace_id=space AND r.previous_operation=op))
$$;
REVOKE ALL ON FUNCTION relay_hosted.customer_key_for_operation(uuid,uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.read_customer_keys(
    origin text, provider uuid, binding bytea, token bytea, op uuid, cursor_id uuid
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; boundary timestamptz; item relay_hosted.customer_keys;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF op IS NOT NULL THEN
        item:=relay_hosted.customer_key_for_operation(ss.workspace_id,op);
        IF item.id IS NULL OR cursor_id IS NOT NULL THEN RETURN '[]'::jsonb; END IF;
        item.issue_operation:=op;
        RETURN jsonb_build_array(relay_hosted.key_summary(item,ss.scope_id));
    END IF;
    IF cursor_id IS NOT NULL THEN
        SELECT k.created_at INTO boundary FROM relay_hosted.customer_keys k
            WHERE k.workspace_id=ss.workspace_id AND k.id=cursor_id;
        IF NOT FOUND THEN RETURN '[]'::jsonb; END IF;
    END IF;
    RETURN (SELECT coalesce(jsonb_agg(page.summary ORDER BY page.created_at DESC,page.id DESC),'[]') FROM
        (SELECT k.id,k.created_at,relay_hosted.key_summary(k,ss.scope_id) AS summary
         FROM relay_hosted.customer_keys k
         WHERE k.workspace_id=ss.workspace_id AND k.revoked_at IS NULL AND k.user_epoch=ss.user_epoch
           AND (cursor_id IS NULL OR (k.created_at,k.id)<(boundary,cursor_id))
         ORDER BY k.created_at DESC,k.id DESC LIMIT 33) page);
END $$;

-- Replace the clone-on-reissue overloads, including their insert-only budget trigger.
DROP TRIGGER inherit_key_budget ON relay_hosted.customer_keys;
DROP FUNCTION relay_hosted.inherit_key_budget();
DROP FUNCTION relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea),
    relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea,text[],bigint),
    relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea,text[]);

CREATE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea,
    models text[] DEFAULT NULL, requested_limit bigint DEFAULT NULL, expected_operation uuid DEFAULT NULL)
    RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys; prior uuid;
    until_at timestamptz; stamp timestamptz; runtime boolean; chosen text[];
BEGIN
    -- Serializes operation claims with other writes and request admission.
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF NOT relay_hosted.valid_key_models(models) OR (original IS NOT NULL AND models IS NOT NULL) THEN
        outcome:='models'; RETURN NEXT; RETURN;
    END IF;
    IF op IS NULL OR name IS NULL OR requested_limit<=0 OR (original IS NOT NULL AND requested_limit IS NOT NULL)
        OR (original IS NULL AND expected_operation IS NOT NULL) THEN
        outcome:='conflict'; RETURN NEXT; RETURN;
    END IF;
    IF models IS NOT NULL THEN
        chosen:=ARRAY(SELECT m FROM unnest(models) m ORDER BY m COLLATE "C");
    END IF;
    k:=relay_hosted.customer_key_for_operation(ss.workspace_id,op);
    IF k.id IS NOT NULL THEN
        SELECT r.previous_operation INTO prior FROM relay_hosted.customer_key_rotations r
            WHERE r.workspace_id=ss.workspace_id AND r.operation_id=op;
        IF k.label=name AND prior IS NOT DISTINCT FROM expected_operation AND (
            (prior IS NOT NULL AND k.id=original AND requested IS NULL) OR
            (prior IS NULL AND k.replaces IS NOT DISTINCT FROM original
                AND k.requested_expiry IS NOT DISTINCT FROM requested
                AND k.requested_models IS NOT DISTINCT FROM chosen
                AND k.requested_limit_micro_usd IS NOT DISTINCT FROM requested_limit)
        ) THEN
            k.issue_operation:=op;
            outcome:='existing'; summary:=relay_hosted.key_summary(k,ss.scope_id);
        ELSE outcome:='conflict'; END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    IF relay_hosted.customer_api_enabled(origin) IS NOT TRUE THEN outcome:='api_disabled'; RETURN NEXT; RETURN; END IF;
    SELECT r.expires_at,r.reason_code='initialize_runtime' INTO STRICT until_at,runtime
        FROM relay_hosted.configuration_revisions r WHERE r.id=ss.scope_id;
    IF original IS NOT NULL THEN
        SELECT x.* INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=original
            FOR NO KEY UPDATE;
        IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
        -- Old clients promised to leave the original active. Never rotate without
        -- an explicit, current version or let two tabs replace each other's secret.
        IF k.issue_operation IS DISTINCT FROM expected_operation OR k.id IS DISTINCT FROM new_id
            OR k.label<>name OR requested IS NOT NULL OR k.verifier=new_verifier
            OR k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
            OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
            outcome:='conflict'; RETURN NEXT; RETURN;
        END IF;
    ELSIF EXISTS (SELECT FROM unnest(chosen) m WHERE NOT EXISTS (
        SELECT FROM relay_hosted.key_model_choices(origin,ss.scope_id) a WHERE a=m COLLATE "C")) THEN
        outcome:='models'; RETURN NEXT; RETURN;
    END IF;
    stamp:=clock_timestamp();
    IF runtime THEN until_at:=least(until_at,stamp+interval '365 days'); END IF;
    IF requested IS NOT NULL THEN
        IF requested<=extract(epoch FROM stamp) OR requested>extract(epoch FROM until_at) THEN
            outcome:='expiry'; RETURN NEXT; RETURN;
        END IF;
        until_at:=to_timestamp(requested);
    END IF;
    IF until_at<=stamp THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    -- One live row per key, but every issuance still consumes its normal allowance.
    IF (SELECT count(*) FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.scope_id=ss.scope_id
        AND x.user_epoch=ss.user_epoch AND (NOT runtime OR x.created_at>stamp-interval '24 hours'
            OR (x.revoked_at IS NULL AND x.expires_at>stamp)))
        + (SELECT count(*) FROM relay_hosted.customer_key_rotations r
            JOIN relay_hosted.customer_keys x ON x.id=r.key_id
            WHERE r.workspace_id=ss.workspace_id AND x.scope_id=ss.scope_id AND x.user_epoch=ss.user_epoch
                AND (NOT runtime OR r.rotated_at>stamp-interval '24 hours'))>=32 THEN
        outcome:='limit'; RETURN NEXT; RETURN;
    END IF;
    IF original IS NOT NULL THEN
        -- A waiting claim rechecks the key by ID. Do not let it borrow the
        -- new secret. Already dispatched work keeps its hold and settles normally.
        PERFORM relay_hosted.finish_text(t.offer_id,t.id,t.attempt_id,'not_sent',NULL,NULL,NULL)
            FROM relay_hosted.text_requests t
            WHERE t.workspace_id=ss.workspace_id AND t.key_id=original
                AND t.closed_at IS NULL AND t.execution='reserved' AND t.claimed_at IS NULL;
        INSERT INTO relay_hosted.customer_key_rotations(workspace_id,key_id,operation_id,previous_operation,rotated_at)
            VALUES(ss.workspace_id,k.id,op,k.issue_operation,stamp);
        UPDATE relay_hosted.customer_keys x SET verifier=new_verifier,issue_operation=op
            WHERE x.id=original RETURNING x.* INTO STRICT k;
    ELSE
        INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,requested_expiry,verifier,
            user_epoch,installation_epoch,created_at,expires_at,allowed_models,requested_models,
            monthly_limit_micro_usd,requested_limit_micro_usd)
            VALUES(new_id,ss.workspace_id,ss.scope_id,op,name,requested,new_verifier,
                ss.user_epoch,ss.installation_epoch,stamp,until_at,chosen,chosen,requested_limit,requested_limit)
            RETURNING * INTO k;
    END IF;
    outcome:='issued'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea,text[],bigint,uuid)
    FROM PUBLIC;
