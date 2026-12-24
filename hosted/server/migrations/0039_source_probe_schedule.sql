CREATE TABLE relay_hosted.source_probe_settings (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    source_id uuid NOT NULL,
    revision bigint NOT NULL CHECK (revision>0),
    interval_s integer CHECK (interval_s BETWEEN 60 AND 604800 AND interval_s%60=0),
    PRIMARY KEY (installation_id,source_id)
);

CREATE TABLE relay_hosted.source_probe_jobs (
    item uuid PRIMARY KEY REFERENCES relay_hosted.text_inventory(id),
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    settings_revision bigint NOT NULL,
    rate_revision bigint NOT NULL,
    failures integer NOT NULL DEFAULT 0 CHECK (failures BETWEEN 0 AND 8),
    due_at timestamptz NOT NULL,
    lease uuid UNIQUE
);

CREATE INDEX source_probe_expired ON relay_hosted.source_probe_jobs(installation_id,due_at,item) WHERE lease IS NOT NULL;

CREATE TABLE relay_hosted.source_probe_attempts (
    id uuid PRIMARY KEY,
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    source_id uuid NOT NULL,
    item uuid NOT NULL,
    rate_revision bigint NOT NULL,
    claimed_at timestamptz NOT NULL,
    month_utc date NOT NULL,
    bound_micro_usd bigint NOT NULL CHECK (bound_micro_usd BETWEEN 0 AND 100000),
    input_bound integer NOT NULL CHECK (input_bound>0),
    output_bound integer NOT NULL CHECK (output_bound BETWEEN 1 AND 64),
    finished_at timestamptz,
    valued_micro_usd numeric(39,0) CHECK (valued_micro_usd>=0),
    reconciled_at timestamptz,
    CHECK (valued_micro_usd IS NULL OR finished_at IS NOT NULL),
    FOREIGN KEY (item,rate_revision) REFERENCES relay_hosted.text_purchase_rates(item,revision)
);

CREATE INDEX active_source_probe_attempt ON relay_hosted.source_probe_attempts(source_id) WHERE finished_at IS NULL;

CREATE OR REPLACE FUNCTION relay_hosted.text_probe_in_flight(source uuid) RETURNS boolean
    LANGUAGE sql STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_check_attempts j
        WHERE j.source_id=source AND j.claimed AND j.expires_at>clock_timestamp()
        AND NOT EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=j.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.operation_id=j.id))
    OR EXISTS(SELECT FROM relay_hosted.source_probe_attempts a
        JOIN relay_hosted.source_probe_jobs j ON j.lease=a.id
        WHERE a.source_id=source AND a.finished_at IS NULL AND j.due_at>clock_timestamp())
$$;

CREATE FUNCTION relay_hosted.source_probe_retry_seconds(failures integer, retry_s bigint) RETURNS bigint
    LANGUAGE sql VOLATILE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT greatest($2,delay+floor(random()*least(60,greatest(1,delay/10)))::bigint)
    FROM (SELECT (ARRAY[60,300,600,1200,1800,3600,21600,86400])[least(8,greatest(1,$1))] AS delay) x
$$;

CREATE FUNCTION relay_hosted.owner_source_probe(origin text, tag bytea, target uuid) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN coalesce((SELECT jsonb_build_object('source_id',target,'revision',coalesce(p.revision,0)::text,
        'interval_s',p.interval_s)
        FROM relay_hosted.installations h JOIN relay_hosted.connection_secret_slots k ON k.installation_id=h.id
        LEFT JOIN relay_hosted.source_probe_settings p ON (p.installation_id,p.source_id)=(h.id,target)
        LEFT JOIN relay_hosted.source_serving s ON (s.installation_id,s.source_id)=(h.id,target)
        WHERE h.public_origin=origin AND k.connection_id=target AND k.purpose='provider'
            AND k.generation IS NOT NULL AND s.action IS DISTINCT FROM 'trash'),'{}'::jsonb);
END $$;

CREATE FUNCTION relay_hosted.save_source_probe(origin text, tag bytea, target uuid, expected bigint, period integer) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE owner relay_hosted.admin_sessions; iid uuid; current relay_hosted.source_probe_settings;
BEGIN
    IF expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR period IS NOT NULL AND (period NOT BETWEEN 60 AND 604800 OR period%60<>0) THEN RETURN 'invalid'; END IF;
    owner:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF owner.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
    IF owner.expires_at<=clock_timestamp() OR owner.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    IF NOT (coalesce(relay_hosted.owner_source_probe(origin,tag,target),'{}') ? 'source_id') THEN RETURN 'missing'; END IF;
    SELECT * INTO current FROM relay_hosted.source_probe_settings p WHERE (p.installation_id,p.source_id)=(iid,target);
    IF current.interval_s IS NOT DISTINCT FROM period THEN RETURN 'saved'; END IF;
    IF coalesce(current.revision,0)<>expected THEN RETURN 'conflict'; END IF;
    INSERT INTO relay_hosted.source_probe_settings(installation_id,source_id,revision,interval_s)
        VALUES(iid,target,expected+1,period)
        ON CONFLICT (installation_id,source_id) DO UPDATE SET revision=excluded.revision,interval_s=excluded.interval_s;
    RETURN 'saved';
END $$;

-- The existing generation fence enforces explicitly chosen wires. In automatic
-- mode, prefer the source's saved native wire instead of probing all adapters.
CREATE FUNCTION relay_hosted.source_probe_targets(origin text) RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT DISTINCT ON (b.source_id,b.model) b.*
    FROM relay_hosted.installations h
    JOIN relay_hosted.service_control ctl ON ctl.installation_id=h.id
    JOIN relay_hosted.source_probe_settings s ON s.installation_id=h.id AND s.interval_s IS NOT NULL
    JOIN relay_hosted.text_supply_binding b ON (b.scope_id,b.source_id)=(ctl.qualification_scope_ref,s.source_id)
    JOIN relay_hosted.text_inventory i ON i.id=b.id
    LEFT JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(h.id,s.source_id)
        AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
    LEFT JOIN relay_hosted.reference_publishers p ON (p.installation_id,p.model)=(h.id,lower(b.model COLLATE "C"))
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(h.id,b.source_id)
    WHERE h.public_origin=$1 AND ctl.mode='qualification' AND relay_hosted.customer_effects_open(b.scope_id)
        AND b.rate_revision IS NOT NULL AND least(b.valid_until,b.scope_expires_at)>statement_timestamp()+interval '60 seconds'
        AND NOT relay_hosted.text_inventory_fenced(b.id) AND NOT coalesce(v.paused,false)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks x
            WHERE (x.installation_id,x.source_id,x.model)=(h.id,b.source_id,b.model))
    ORDER BY b.source_id,b.model,
        (i.wire_api=coalesce(w.group_overrides->>coalesce(p.publisher,'other'),relay_hosted.text_endpoint_wire(w.endpoint))) DESC NULLS LAST,
        b.checked_at DESC,b.id
$$;

CREATE FUNCTION relay_hosted.take_source_probe(origin text) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE b relay_hosted.text_supply_binding; settings relay_hosted.source_probe_settings;
    job relay_hosted.source_probe_jobs; stamp timestamptz:=clock_timestamp(); target uuid; expired uuid; was_claimed boolean;
BEGIN
    IF NOT pg_try_advisory_xact_lock(hashtextextended('source-probe-queue',0)) THEN RETURN NULL; END IF;
    -- Expire leases even after the source is paused or checking is disabled.
    SELECT j.lease,i.source_id INTO expired,target FROM relay_hosted.source_probe_jobs j
        JOIN relay_hosted.text_inventory i ON i.id=j.item
        JOIN relay_hosted.installations h ON h.id=j.installation_id
        WHERE h.public_origin=origin AND j.lease IS NOT NULL AND j.due_at<=stamp
        ORDER BY j.due_at,j.item LIMIT 1;
    IF FOUND THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
        SELECT * INTO job FROM relay_hosted.source_probe_jobs j WHERE j.lease=expired FOR UPDATE;
        IF FOUND THEN
            UPDATE relay_hosted.source_probe_attempts a SET finished_at=stamp
                WHERE a.id=expired AND a.finished_at IS NULL;
            was_claimed:=FOUND;
            UPDATE relay_hosted.source_probe_jobs j SET lease=NULL,
                failures=CASE WHEN was_claimed THEN least(job.failures+1,8) ELSE job.failures END,
                due_at=stamp+make_interval(secs=>relay_hosted.source_probe_retry_seconds(job.failures+1,0))
                WHERE j.item=job.item;
        END IF;
        RETURN NULL;
    END IF;
    SELECT x.* INTO b FROM relay_hosted.source_probe_targets(origin) x
        LEFT JOIN relay_hosted.source_probe_jobs j ON j.item=x.id
        JOIN relay_hosted.installations h ON h.public_origin=origin
        JOIN relay_hosted.source_probe_settings p ON (p.installation_id,p.source_id)=(h.id,x.source_id)
        WHERE j.lease IS NULL AND (j.due_at IS NULL OR j.due_at<=stamp
            OR j.failures=0 AND (j.settings_revision,j.rate_revision)<>(p.revision,x.rate_revision))
            AND NOT EXISTS(SELECT FROM relay_hosted.text_route_waits w
                WHERE (w.source_id,w.model)=(x.source_id,x.model) AND w.not_before>stamp)
        ORDER BY coalesce(j.due_at,'-infinity'),x.id LIMIT 1;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||b.source_id::text,0));
    SELECT p.* INTO settings FROM relay_hosted.source_probe_settings p JOIN relay_hosted.installations h ON h.id=p.installation_id
        WHERE h.public_origin=origin AND p.source_id=b.source_id AND p.interval_s IS NOT NULL;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT * INTO job FROM relay_hosted.source_probe_jobs j WHERE j.item=b.id FOR UPDATE;
    IF job.lease IS NOT NULL THEN RETURN NULL; END IF;
    INSERT INTO relay_hosted.source_probe_jobs AS j(item,installation_id,settings_revision,rate_revision,due_at,lease)
        VALUES(b.id,settings.installation_id,settings.revision,b.rate_revision,stamp+interval '90 seconds',gen_random_uuid())
        ON CONFLICT (item) DO UPDATE SET
            settings_revision=excluded.settings_revision,rate_revision=excluded.rate_revision,
            due_at=excluded.due_at,lease=excluded.lease
        RETURNING * INTO job;
    RETURN jsonb_build_object('lease',job.lease,'scope',b.scope_id,'model',b.model,
        'source',b.source_id,'endpoint',b.base_url,'provider_revision',b.provider_revision,
        'proxy_revision',b.proxy_revision,'uses_proxy',b.uses_proxy,'direct_ipv4',host(b.direct_ipv4),
        'max_input_bytes',b.max_input_bytes,'max_output_tokens',least(64,b.max_output_tokens),
        'tokens_per_byte',b.tokens_per_byte,'overhead_tokens',b.overhead_tokens);
END $$;

CREATE FUNCTION relay_hosted.claim_source_probe(origin text, lease_id uuid, bytes integer, outputs integer) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE target uuid; iid uuid; b relay_hosted.text_supply_binding; job relay_hosted.source_probe_jobs;
    stamp timestamptz:=clock_timestamp(); period date; bound bigint; sized integer;
BEGIN
    IF bytes NOT BETWEEN 1 AND 512 OR outputs NOT BETWEEN 1 AND 64 THEN RETURN false; END IF;
    SELECT i.source_id INTO target FROM relay_hosted.source_probe_jobs j
        JOIN relay_hosted.text_inventory i ON i.id=j.item WHERE j.lease=lease_id;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
    SELECT * INTO job FROM relay_hosted.source_probe_jobs j WHERE j.lease=lease_id FOR UPDATE;
    IF NOT FOUND OR job.due_at<=clock_timestamp()+interval '45 seconds'
        OR EXISTS(SELECT FROM relay_hosted.source_probe_attempts a WHERE a.id=lease_id) THEN RETURN false; END IF;
    SELECT x.* INTO b FROM relay_hosted.source_probe_targets(origin) x
        JOIN relay_hosted.installations h ON h.public_origin=origin
        JOIN relay_hosted.source_probe_settings p ON (p.installation_id,p.source_id,p.revision)=(h.id,x.source_id,job.settings_revision)
        WHERE x.id=job.item AND x.rate_revision=job.rate_revision AND bytes<=x.max_input_bytes AND outputs<=x.max_output_tokens;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    stamp:=clock_timestamp();
    period:=date_trunc('month',stamp AT TIME ZONE 'UTC')::date;
    sized:=bytes*b.tokens_per_byte+b.overhead_tokens;
    SELECT relay_hosted.text_terms_bound(relay_hosted.text_purchase_terms(p),sized,outputs,3::smallint) INTO STRICT bound
        FROM relay_hosted.text_purchase_rates p WHERE (p.item,p.revision)=(b.id,b.rate_revision);
    IF bound>100000 OR relay_hosted.text_source_state(target,b.model,bound,stamp)<>'ready' THEN RETURN false; END IF;
    INSERT INTO relay_hosted.source_probe_attempts(id,installation_id,source_id,item,rate_revision,claimed_at,
        month_utc,bound_micro_usd,input_bound,output_bound)
        VALUES(lease_id,iid,target,b.id,b.rate_revision,stamp,period,bound,sized,outputs);
    INSERT INTO relay_hosted.text_purchase_periods AS p(source_id,month_utc,outstanding_micro_usd) VALUES(target,period,bound)
        ON CONFLICT (source_id,month_utc) DO UPDATE SET outstanding_micro_usd=p.outstanding_micro_usd+excluded.outstanding_micro_usd;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.finish_source_probe(origin text, lease_id uuid, healthy boolean, retry_s bigint,
    inputs bigint, cached bigint, outputs bigint, writes jsonb) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE job relay_hosted.source_probe_jobs; a relay_hosted.source_probe_attempts;
    target uuid; iid uuid; streak integer; period_s integer; actual numeric; within_bound boolean; current_check boolean;
BEGIN
    SELECT i.source_id,h.id INTO target,iid FROM relay_hosted.source_probe_jobs j
        JOIN relay_hosted.text_inventory i ON i.id=j.item
        JOIN relay_hosted.installations h ON h.id=j.installation_id AND h.public_origin=origin WHERE j.lease=lease_id;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
    SELECT * INTO job FROM relay_hosted.source_probe_jobs j WHERE j.lease=lease_id FOR UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT s.interval_s INTO period_s FROM relay_hosted.source_probe_settings s WHERE (s.installation_id,s.source_id)=(iid,target);
    SELECT EXISTS(SELECT FROM relay_hosted.source_probe_targets(origin) b
        JOIN relay_hosted.source_probe_settings s ON (s.installation_id,s.source_id)=(iid,target)
        WHERE (b.id,b.rate_revision,s.revision)=(job.item,job.rate_revision,job.settings_revision)) INTO current_check;
    SELECT * INTO a FROM relay_hosted.source_probe_attempts x WHERE x.id=lease_id AND x.installation_id=iid;
    IF a.id IS NOT NULL THEN
        SELECT relay_hosted.text_metered_value(relay_hosted.text_purchase_terms(p),inputs,cached,outputs,
            CASE WHEN writes->>'state' IS DISTINCT FROM 'zero' THEN writes END,3::smallint,i.wire_api,false)
            INTO actual FROM relay_hosted.text_purchase_rates p JOIN relay_hosted.text_inventory i ON i.id=p.item
            WHERE (p.item,p.revision)=(a.item,a.rate_revision) AND outputs>=0;
        UPDATE relay_hosted.source_probe_attempts SET valued_micro_usd=actual,finished_at=clock_timestamp() WHERE id=a.id;
        IF actual IS NOT NULL THEN
            UPDATE relay_hosted.text_purchase_periods p SET accounted_micro_usd=p.accounted_micro_usd+actual,
                outstanding_micro_usd=p.outstanding_micro_usd-a.bound_micro_usd
                WHERE (p.source_id,p.month_utc)=(target,a.month_utc);
            IF NOT FOUND THEN RAISE EXCEPTION 'probe purchase projection mismatch'; END IF;
        END IF;
    END IF;
    within_bound:=actual<=a.bound_micro_usd AND
        coalesce(inputs,(writes->>'input_tokens')::bigint)<=a.input_bound AND outputs<=a.output_bound;
    streak:=CASE WHEN a.id IS NULL OR NOT current_check THEN job.failures WHEN healthy IS TRUE AND within_bound THEN 0
        ELSE least(job.failures+1,8) END;
    UPDATE relay_hosted.source_probe_jobs j SET lease=NULL,
        failures=streak,
        due_at=clock_timestamp()+make_interval(secs=>CASE WHEN NOT current_check THEN least(604800,greatest(0,retry_s))
            WHEN streak=0 OR a.id IS NULL THEN coalesce(period_s,60)
            ELSE relay_hosted.source_probe_retry_seconds(streak,least(604800,greatest(0,retry_s))) END)
        WHERE j.item=job.item;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.source_probe_failed(binding relay_hosted.text_supply_binding) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.source_probe_jobs j WHERE j.item=(binding).id AND j.failures>0)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_supplier_binding_ready(b relay_hosted.text_supply_binding) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT NOT relay_hosted.source_probe_failed(b) AND NOT EXISTS(SELECT FROM relay_hosted.text_route_waits w
        WHERE (w.source_id,w.model)=((b).source_id,(b).model) AND w.not_before>statement_timestamp())
$$;

-- Owner maintenance reconciles an unknown attempt only against provider evidence.
CREATE FUNCTION relay_hosted.reconcile_source_probe(origin text, attempt uuid, actual bigint) RETURNS boolean
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
    AS $$
DECLARE target uuid; a relay_hosted.source_probe_attempts;
BEGIN
    IF actual<0 THEN RETURN false; END IF;
    SELECT i.source_id INTO target FROM relay_hosted.source_probe_attempts p
        JOIN relay_hosted.installations h ON h.id=p.installation_id AND h.public_origin=origin
        JOIN relay_hosted.text_inventory i ON i.id=p.item WHERE p.id=attempt;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
    SELECT * INTO STRICT a FROM relay_hosted.source_probe_attempts p WHERE p.id=attempt FOR UPDATE;
    IF a.finished_at IS NULL THEN RETURN false; END IF;
    IF a.valued_micro_usd IS NOT NULL THEN RETURN a.valued_micro_usd=actual; END IF;
    UPDATE relay_hosted.source_probe_attempts SET valued_micro_usd=actual,reconciled_at=clock_timestamp() WHERE id=attempt;
    UPDATE relay_hosted.text_purchase_periods p SET accounted_micro_usd=p.accounted_micro_usd+actual,
        outstanding_micro_usd=p.outstanding_micro_usd-a.bound_micro_usd WHERE (p.source_id,p.month_utc)=(target,a.month_utc);
    IF NOT FOUND THEN RAISE EXCEPTION 'probe purchase projection mismatch'; END IF;
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_offer_supply(o relay_hosted.text_offers)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT s.* FROM relay_hosted.affordable_text_offer_supply(o) s WHERE NOT relay_hosted.source_probe_failed(s)
$$;

-- A temporary health check failure must not rewrite the published catalog.
CREATE OR REPLACE VIEW relay_hosted.active_text_listings AS
SELECT h.public_origin,r.id AS item,o.id,o.scope_id,o.source_id,o.provider_revision,
    o.base_url,o.model,o.revision,o.max_input_bytes,o.max_output_tokens,o.tokens_per_byte,
    o.overhead_tokens,o.input_rate,o.cached_rate,o.output_rate,o.close_after_s,o.created_at,
    o.inventory_id,o.sale_review_revision
FROM relay_hosted.text_model_rules r
JOIN relay_hosted.text_offers o ON o.id=r.last_offer AND o.inventory_id=r.id
JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.mode='qualification'
JOIN relay_hosted.installations h ON h.id=s.installation_id
WHERE r.enabled AND r.admitted
    AND relay_hosted.text_pool_model_enabled(o.scope_id,o.model)
    AND NOT relay_hosted.model_publication_due(h.id,o.model,false,clock_timestamp())
    AND EXISTS(SELECT FROM relay_hosted.affordable_text_offer_supply(o))
    AND CASE WHEN (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
        THEN relay_hosted.text_offer_has_subscription(o.id,statement_timestamp()) ELSE true END;

REVOKE ALL ON FUNCTION relay_hosted.owner_source_probe(text,bytea,uuid),
    relay_hosted.save_source_probe(text,bytea,uuid,bigint,integer),relay_hosted.source_probe_targets(text),
    relay_hosted.take_source_probe(text),relay_hosted.claim_source_probe(text,uuid,integer,integer),
    relay_hosted.finish_source_probe(text,uuid,boolean,bigint,bigint,bigint,bigint,jsonb),
    relay_hosted.reconcile_source_probe(text,uuid,bigint),
    relay_hosted.source_probe_retry_seconds(integer,bigint),relay_hosted.source_probe_failed(relay_hosted.text_supply_binding)
    FROM PUBLIC;
