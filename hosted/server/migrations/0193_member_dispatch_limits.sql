-- A manual value is an upper bound, never evidence that a source is healthy.
-- Old single-slot credentials stay single-slot until the owner selects Auto.
ALTER TABLE relay_hosted.text_api_windows ADD COLUMN automatic boolean NOT NULL DEFAULT false;
ALTER TABLE relay_hosted.text_pool_rotation_changes ADD COLUMN limit_edits jsonb NOT NULL DEFAULT '[]';

-- Project only configured minutes. Multiple signed model routes of one account
-- point at the same physical ledger. The account controller owns their mapping.
CREATE TABLE relay_hosted.member_minute_limits (
    source_id uuid PRIMARY KEY,
    account_scope uuid,
    physical uuid NOT NULL,
    rpm integer NOT NULL CHECK (rpm BETWEEN 1 AND 1000000),
    CHECK (account_scope IS NOT NULL OR physical=source_id)
);
CREATE INDEX member_minute_account ON relay_hosted.member_minute_limits(account_scope,physical);
CREATE TABLE relay_hosted.member_minute_claims (
    physical uuid NOT NULL,
    account boolean NOT NULL,
    position bigint NOT NULL,
    sent_at timestamptz NOT NULL,
    PRIMARY KEY(physical,account,position)
);
CREATE INDEX member_minute_expiry ON relay_hosted.member_minute_claims(sent_at);
REVOKE ALL ON relay_hosted.member_minute_limits,relay_hosted.member_minute_claims FROM PUBLIC;

CREATE FUNCTION relay_hosted.publish_account_minute() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    -- A newly published model can be bound after the roster has already
    -- been stored. Unchanged rosters don't fire the policy trigger again.
    IF TG_TABLE_NAME='local_account_sources' THEN
        INSERT INTO relay_hosted.member_minute_limits(source_id,account_scope,physical,rpm)
        SELECT NEW.source_id,p.scope_id,p.capacity_key,(p.policy->>'rpm')::integer
        FROM relay_hosted.service_control c JOIN relay_hosted.local_account_rotation p
            ON (p.scope_id,p.capacity_key)=(c.qualification_scope_ref,NEW.capacity_key)
        WHERE c.installation_id=NEW.installation_id AND p.routes->>NEW.model=NEW.source_id::text
            AND (p.policy->>'rpm')::integer>0
        ON CONFLICT (source_id) DO UPDATE SET account_scope=excluded.account_scope,
            physical=excluded.physical,rpm=excluded.rpm;
        RETURN NULL;
    END IF;
    IF TG_OP='UPDATE' AND OLD.routes=NEW.routes AND (OLD.scope_id,OLD.capacity_key)=(NEW.scope_id,NEW.capacity_key)
        AND OLD.policy->'rpm' IS NOT DISTINCT FROM NEW.policy->'rpm' THEN RETURN NEW; END IF;
    IF TG_OP<>'INSERT' AND OLD.policy ? 'rpm' THEN
        DELETE FROM relay_hosted.member_minute_limits
            WHERE (account_scope,physical)=(OLD.scope_id,OLD.capacity_key);
    END IF;
    IF TG_OP<>'DELETE' AND (NEW.policy->>'rpm')::integer>0 THEN
        -- Never allow an account roster to assign a policy to an API source.
        INSERT INTO relay_hosted.member_minute_limits(source_id,account_scope,physical,rpm)
        SELECT a.source_id,NEW.scope_id,NEW.capacity_key,(NEW.policy->>'rpm')::integer
        FROM jsonb_each_text(NEW.routes) r
        JOIN relay_hosted.local_account_sources a ON (a.source_id,a.model)=(r.value::uuid,r.key)
        JOIN relay_hosted.service_control c ON c.installation_id=a.installation_id
        WHERE c.qualification_scope_ref=NEW.scope_id AND a.capacity_key=NEW.capacity_key
        ON CONFLICT (source_id) DO UPDATE SET account_scope=excluded.account_scope,
            physical=excluded.physical,rpm=excluded.rpm;
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.publish_account_minute() FROM PUBLIC;
CREATE TRIGGER publish_account_minute AFTER INSERT OR UPDATE OR DELETE ON relay_hosted.local_account_rotation
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.publish_account_minute();
CREATE TRIGGER bind_account_minute AFTER INSERT OR UPDATE OF capacity_key ON relay_hosted.local_account_sources
    FOR EACH ROW WHEN (NEW.capacity_key IS NOT NULL) EXECUTE FUNCTION relay_hosted.publish_account_minute();

-- The quote and all locked claims use this gate. No ledger read for an
-- unconfigured source. Two index seeks, even for a high RPM or a reduction
-- mid-minute. Positions are contiguous under the existing physical lock;
-- only expired entries can be removed.
CREATE FUNCTION relay_hosted.member_minute_full(src uuid, stamp timestamptz)
    RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.member_minute_limits m WHERE m.source_id=src
        AND EXISTS(SELECT FROM relay_hosted.member_minute_claims c
            WHERE (c.physical,c.account)=(m.physical,m.account_scope IS NOT NULL)
                AND c.position=(SELECT p.position FROM relay_hosted.member_minute_claims p
                    WHERE (p.physical,p.account)=(m.physical,m.account_scope IS NOT NULL)
                    ORDER BY p.position DESC LIMIT 1)-m.rpm+1
                AND c.sent_at>stamp-interval '1 minute'))
$$;
REVOKE ALL ON FUNCTION relay_hosted.member_minute_full(uuid,timestamptz) FROM PUBLIC;

-- The selected item (not the offer's first source) is known at purchase.
-- This is still the source/account-locked claim transaction. A duplicate,
-- a rolled-back claim and a quote never add a timestamp.
CREATE FUNCTION relay_hosted.record_member_minute() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE resource uuid; card boolean; stamp timestamptz;
BEGIN
    IF NOT EXISTS(SELECT FROM relay_hosted.member_minute_limits) THEN RETURN NULL; END IF;
    IF TG_TABLE_NAME='text_purchase_attempts' THEN
        SELECT m.physical,m.account_scope IS NOT NULL,r.claimed_at INTO resource,card,stamp
        FROM relay_hosted.text_inventory i JOIN relay_hosted.member_minute_limits m USING(source_id)
        JOIN relay_hosted.text_requests r ON r.attempt_id=NEW.attempt_id WHERE i.id=NEW.item;
    ELSE
        SELECT m.physical,false,r.claimed_at INTO resource,card,stamp
        FROM relay_hosted.member_minute_limits m JOIN relay_hosted.text_requests r ON r.id=NEW.id
        WHERE m.source_id=NEW.source_id AND m.account_scope IS NULL;
    END IF;
    IF resource IS NULL THEN RETURN NULL; END IF;
    INSERT INTO relay_hosted.member_minute_claims
        SELECT resource,card,1+coalesce((SELECT p.position FROM relay_hosted.member_minute_claims p
            WHERE (p.physical,p.account)=(resource,card) ORDER BY p.position DESC LIMIT 1),0),stamp;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_member_minute() FROM PUBLIC;
CREATE TRIGGER record_member_minute AFTER INSERT ON relay_hosted.text_purchase_attempts
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.record_member_minute();
CREATE TRIGGER record_member_minute AFTER INSERT ON relay_hosted.image_purchase_attempts
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.record_member_minute();

-- Use the worker's existing maintenance pass, including for retired sources.
-- Do not add another database call or run deletion in the claim transaction.
ALTER FUNCTION relay_hosted.purge_text_supply() RENAME TO purge_text_supply_sets;
CREATE FUNCTION relay_hosted.purge_text_supply() RETURNS void
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    PERFORM relay_hosted.purge_text_supply_sets();
    BEGIN
        LOCK TABLE relay_hosted.member_minute_claims IN ROW EXCLUSIVE MODE NOWAIT;
        DELETE FROM relay_hosted.member_minute_claims WHERE ctid IN (
            SELECT ctid FROM relay_hosted.member_minute_claims
            WHERE sent_at<=statement_timestamp()-interval '1 minute'
            ORDER BY sent_at LIMIT 4096 FOR UPDATE SKIP LOCKED);
    EXCEPTION WHEN lock_not_available THEN NULL;
    END;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.purge_text_supply() FROM PUBLIC;

ALTER FUNCTION relay_hosted.text_state_at_capacity(uuid,text,bigint,timestamptz,boolean)
    RENAME TO text_state_before_minute;
CREATE FUNCTION relay_hosted.text_state_at_capacity(
    src uuid, model_id text, cost bigint, stamp timestamptz, at_capacity boolean)
    RETURNS text LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN relay_hosted.text_state_before_minute(src,model_id,cost,stamp,
        at_capacity OR relay_hosted.member_minute_full(src,stamp));
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_state_at_capacity(uuid,text,bigint,timestamptz,boolean) FROM PUBLIC;

-- Keep credential, proxy, grant and incident checks in the trained window.
ALTER FUNCTION relay_hosted.text_api_slots(uuid) RENAME TO trained_api_slots;
CREATE FUNCTION relay_hosted.text_api_slots(src uuid) RETURNS integer
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE width integer:=relay_hosted.trained_api_slots(src);
BEGIN
    IF width>1 AND EXISTS(SELECT FROM relay_hosted.text_api_windows WHERE source_id=src AND automatic)
        THEN RETURN least(width,greatest(1,relay_hosted.text_executor_window())); END IF;
    RETURN width;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_api_slots(uuid) FROM PUBLIC;

-- Direct operator configuration always means a manual ceiling. Don't train
-- a larger automatic window when the executors couldn't exercise it.
CREATE FUNCTION relay_hosted.guard_api_growth() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF TG_ARGV[0]='manual' THEN NEW.automatic:=false;
    ELSIF NEW.slots>OLD.slots AND NEW.automatic
        AND NEW.slots>coalesce(relay_hosted.text_executor_window(),1)
        THEN NEW.slots:=OLD.slots; NEW.successes:=0;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.guard_api_growth() FROM PUBLIC;
CREATE TRIGGER api_manual_ceiling BEFORE UPDATE OF ceiling ON relay_hosted.text_api_windows
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.guard_api_growth('manual');
CREATE TRIGGER api_window_growth BEFORE UPDATE OF slots ON relay_hosted.text_api_windows
    FOR EACH ROW WHEN (NEW.automatic AND NEW.slots>OLD.slots) EXECUTE FUNCTION relay_hosted.guard_api_growth('growth');

-- Extend the authorized roster rather than rebuilding inventory. Bind the
-- revision to configuration, never to transient occupancy or learned width.
ALTER FUNCTION relay_hosted.text_pool_rotation_view(uuid,uuid,relay_hosted.text_pool_rotation_changes)
    RENAME TO text_pool_rotation_roster;
CREATE FUNCTION relay_hosted.text_pool_rotation_view(iid uuid, scope uuid, policy relay_hosted.text_pool_rotation_changes)
    RETURNS jsonb LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
DECLARE roster jsonb; members jsonb; revisions jsonb;
BEGIN
    roster:=relay_hosted.text_pool_rotation_roster(iid,scope,policy);
    IF roster ? 'error' THEN RETURN roster; END IF;
    SELECT coalesce(jsonb_agg(x.item || CASE WHEN g.source_id IS NULL THEN '{}'::jsonb ELSE
            jsonb_build_object('max_concurrency',CASE WHEN w.automatic THEN 0 ELSE coalesce(w.ceiling,1) END,
                'requests_per_minute',coalesce(m.rpm,0)) END ORDER BY x.n),'[]'),
        jsonb_agg(jsonb_build_array(g.provider_revision,g.proxy_revision) ORDER BY x.n)
    INTO members,revisions
    FROM jsonb_array_elements(roster->'members') WITH ORDINALITY x(item,n)
    LEFT JOIN relay_hosted.text_live_generations g ON g.installation_id=iid AND g.source_id=(x.item->>'source_id')::uuid
        AND NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity v WHERE v.connection_id=g.source_id)
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.source_id=g.source_id)
        AND EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.local_source IS NULL
            AND (i.scope_id,i.source_id,i.provider_revision,i.proxy_revision)=(scope,g.source_id,g.provider_revision,g.proxy_revision))
    LEFT JOIN relay_hosted.text_api_windows w ON (w.source_id,w.provider_revision,w.proxy_revision)
        =(g.source_id,g.provider_revision,g.proxy_revision)
    LEFT JOIN relay_hosted.member_minute_limits m ON m.source_id=g.source_id AND m.account_scope IS NULL;
    RETURN roster || jsonb_build_object('members',members,'revision',
        encode(sha256(convert_to(jsonb_build_array(roster->'revision',members,revisions)::text,'UTF8')),'hex'));
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_pool_rotation_view(uuid,uuid,relay_hosted.text_pool_rotation_changes) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.owner_pool_rotation(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE view_data jsonb; members jsonb; executor jsonb;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT relay_hosted.text_pool_rotation_view(h.id,q.id,relay_hosted.current_text_pool_rotation(q.id))
        INTO view_data FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.expires_at>statement_timestamp();
    IF view_data IS NULL THEN RETURN '{"error":"missing"}'; END IF;
    IF view_data ? 'error' THEN RETURN view_data; END IF;
    executor:=relay_hosted.owner_executor_load(origin,tag)-'storage_mib';
    WITH occupied AS (
        SELECT coalesce(i.source_id,o.source_id) AS source_id,count(*) AS active
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain') GROUP BY 1
    ), busy_proxies AS (
        SELECT b.source_id FROM relay_hosted.owner_proxy_sources b
        JOIN relay_hosted.installations h ON h.id=b.installation_id AND h.public_origin=origin
        JOIN relay_hosted.connection_secret_slots s ON (s.installation_id,s.connection_id,s.purpose)
            =(b.installation_id,b.source_id,'proxy') AND s.generation IS NOT NULL
        JOIN jsonb_array_elements(relay_hosted.owner_proxies(origin,tag)->'items') p
            ON (p->>'id')::uuid=b.proxy_id
        WHERE (p->'load'->>'active')::bigint >= (p->'load'->>'capacity')::bigint
    ), rows AS MATERIALIZED (
        SELECT item,n,(item->>'source_id')::uuid AS src,relay_hosted.text_api_slots((item->>'source_id')::uuid) AS slots
        FROM jsonb_array_elements(view_data->'members') WITH ORDINALITY x(item,n)
    )
    SELECT coalesce(jsonb_agg(x.item || jsonb_build_object('active',coalesce(o.active,0),'slots',x.slots,
        'pressure',CASE
            WHEN relay_hosted.member_minute_full(x.src,statement_timestamp()) THEN 'minute'
            WHEN b.source_id IS NOT NULL THEN 'proxy'
            WHEN o.active>=x.slots THEN 'source'
            WHEN EXISTS(SELECT FROM relay_hosted.text_route_waits w
                WHERE w.source_id=x.src AND w.not_before>statement_timestamp()) THEN 'provider'
            WHEN relay_hosted.text_probe_in_flight(x.src) THEN 'probe'
        END) ORDER BY x.n),'[]') INTO members FROM rows x LEFT JOIN occupied o ON o.source_id=x.src
        LEFT JOIN busy_proxies b ON b.source_id=x.src;
    RETURN jsonb_set(view_data,'{members}',members) || CASE WHEN executor IS NULL THEN '{}'::jsonb
        ELSE jsonb_build_object('executor',executor) END;
END $$;

-- One owner operation, including a limits-only edit. Replay must match the
-- whole intent. The old entry point preserves limits across an order change.
CREATE FUNCTION relay_hosted.change_pool_rotation(origin text, tag bytea, op uuid, scope uuid,
    expected text, strategy text, desired uuid[], edits jsonb) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE ss relay_hosted.admin_sessions; sc relay_hosted.service_control; prior relay_hosted.text_pool_rotation_changes;
    snapshot jsonb; ord uuid[]; stamp timestamptz; row_edit record; saved jsonb;
BEGIN
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR scope IS NULL OR scope='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected COLLATE "C" !~ '^[0-9a-f]{64}$'
        OR strategy IS NULL OR strategy NOT IN ('automatic','round_robin','failover') OR desired IS NULL
        OR cardinality(desired)>128 OR array_ndims(desired)>1 OR array_lower(desired,1)<>1
        OR (strategy<>'automatic' AND cardinality(desired)=0)
        OR jsonb_typeof(edits) IS DISTINCT FROM 'array'
        THEN RETURN 'invalid'; END IF;
    IF jsonb_array_length(edits)>cardinality(desired) THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT sc FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rotation-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.text_pool_rotation_changes p WHERE p.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.installation_id,prior.scope_id,prior.expected_revision,prior.actor,prior.mode,prior.member_order,prior.limit_edits)
        =(sc.installation_id,scope,expected,ss.user_id,strategy,desired,edits) THEN 'applied' ELSE 'conflict' END; END IF;
    IF sc.mode<>'qualification' OR sc.qualification_scope_ref IS DISTINCT FROM scope THEN RETURN 'conflict'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-pool-rotation:'||scope::text,0));
    IF NOT EXISTS(SELECT FROM relay_hosted.configuration_revisions q WHERE q.id=scope AND q.expires_at>clock_timestamp())
        THEN RETURN 'conflict'; END IF;
    IF EXISTS(SELECT FROM jsonb_array_elements(edits) e WHERE jsonb_typeof(e)<>'object') THEN RETURN 'invalid'; END IF;
    IF EXISTS(SELECT FROM jsonb_array_elements(edits) e WHERE
        e-ARRAY['source_id','max_concurrency','requests_per_minute']<>'{}'
        OR NOT (e ?& ARRAY['source_id','max_concurrency','requests_per_minute'])
        OR coalesce(e->>'source_id','') COLLATE "C" !~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
        OR (e->'max_concurrency')::text !~ '^[0-9]{1,2}$' OR (e->'requests_per_minute')::text !~ '^[0-9]{1,7}$')
        OR (SELECT count(DISTINCT e->>'source_id') FROM jsonb_array_elements(edits) e)<>jsonb_array_length(edits)
        THEN RETURN 'invalid'; END IF;
    FOR row_edit IN SELECT * FROM jsonb_to_recordset(edits)
        e(source_id uuid,max_concurrency integer,requests_per_minute integer) ORDER BY source_id LOOP
        IF row_edit.max_concurrency NOT BETWEEN 0 AND 32 OR row_edit.requests_per_minute NOT BETWEEN 0 AND 1000000
            OR NOT row_edit.source_id=ANY(desired) THEN RETURN 'invalid'; END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||row_edit.source_id::text,0));
    END LOOP;
    prior:=relay_hosted.current_text_pool_rotation(scope);
    snapshot:=relay_hosted.text_pool_rotation_view(sc.installation_id,scope,prior);
    IF snapshot ? 'error' THEN RETURN snapshot->>'error'; END IF;
    IF snapshot->>'revision'<>expected THEN RETURN 'conflict'; END IF;
    SELECT ARRAY(SELECT (item->>'source_id')::uuid FROM jsonb_array_elements(snapshot->'members') item) INTO ord;
    IF ARRAY(SELECT id FROM unnest(desired) a(id) ORDER BY id)<>ARRAY(SELECT id FROM unnest(ord) a(id) ORDER BY id)
        OR array_position(desired,NULL) IS NOT NULL OR (strategy='automatic' AND desired<>ord) THEN RETURN 'invalid'; END IF;
    IF (strategy,desired)=(snapshot->>'mode',ord) AND edits='[]' THEN RETURN 'conflict'; END IF;
    -- Validate every member before applying any part of the batch.
    IF EXISTS(SELECT FROM jsonb_array_elements(edits) e WHERE NOT EXISTS(
        SELECT FROM jsonb_array_elements(snapshot->'members') m WHERE m->>'source_id'=e->>'source_id'
        AND m ? 'max_concurrency' AND NOT m @> e)) THEN RETURN 'invalid'; END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    FOR row_edit IN SELECT * FROM jsonb_to_recordset(edits)
        e(source_id uuid,max_concurrency integer,requests_per_minute integer) LOOP
        SELECT item INTO STRICT saved FROM jsonb_array_elements(snapshot->'members') item
            WHERE item->>'source_id'=row_edit.source_id::text;
        IF row_edit.max_concurrency<>(saved->>'max_concurrency')::integer THEN
            PERFORM relay_hosted.configure_text_api_window(row_edit.source_id,
                CASE WHEN row_edit.max_concurrency=0 THEN 32 ELSE row_edit.max_concurrency END);
            UPDATE relay_hosted.text_api_windows SET automatic=(row_edit.max_concurrency=0) WHERE source_id=row_edit.source_id;
        END IF;
        IF row_edit.requests_per_minute=0 THEN
            DELETE FROM relay_hosted.member_minute_limits WHERE source_id=row_edit.source_id AND account_scope IS NULL;
        ELSE
            INSERT INTO relay_hosted.member_minute_limits(source_id,physical,rpm)
                VALUES(row_edit.source_id,row_edit.source_id,row_edit.requests_per_minute)
                ON CONFLICT(source_id) DO UPDATE SET rpm=excluded.rpm;
        END IF;
    END LOOP;
    INSERT INTO relay_hosted.text_pool_rotation_changes(operation_id,installation_id,scope_id,revision,expected_revision,
        mode,member_order,actor,changed_at,limit_edits)
        VALUES(op,sc.installation_id,scope,coalesce(prior.revision,0)+1,expected,strategy,desired,ss.user_id,stamp,edits);
    RETURN 'applied';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.change_pool_rotation(text,bytea,uuid,uuid,text,text,uuid[],jsonb) FROM PUBLIC;
CREATE OR REPLACE FUNCTION relay_hosted.change_pool_rotation(origin text, tag bytea, op uuid, scope uuid,
    expected text, strategy text, desired uuid[]) RETURNS text
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT relay_hosted.change_pool_rotation($1,$2,$3,$4,$5,$6,$7,'[]'::jsonb)
$$;
