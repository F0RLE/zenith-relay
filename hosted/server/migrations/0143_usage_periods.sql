-- Time-partition the replaceable reporting history, not the identity used by
-- receipts, attempts, holds and idempotency. UTC month slots are reusable;
-- the full UTC timestamp is always part of the key. No runtime DDL.
CREATE TABLE relay_hosted.usage_periods (
    month_utc smallint NOT NULL CHECK (month_utc=extract(month FROM bucket)),
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces(id),
    daily boolean NOT NULL,
    bucket timestamp NOT NULL CHECK (bucket=date_trunc(CASE WHEN daily THEN 'day' ELSE 'hour' END,bucket)),
    model text COLLATE "C" NOT NULL,
    requests bigint NOT NULL,
    unsettled bigint NOT NULL,
    samples bigint NOT NULL,
    partial_samples bigint NOT NULL,
    inputs numeric,
    outputs numeric,
    cached numeric,
    cached_base numeric,
    writes numeric,
    spend_micro_usd numeric NOT NULL,
    PRIMARY KEY(month_utc,workspace_id,daily,bucket,model)
) PARTITION BY LIST(month_utc);

-- Balance changes are grouped by posting time, never by request start.
-- Reservation transfers net to zero and are not counted as spending.
CREATE TABLE relay_hosted.wallet_periods (
    month_utc smallint NOT NULL CHECK (month_utc=extract(month FROM bucket)),
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces(id),
    daily boolean NOT NULL,
    bucket timestamp NOT NULL CHECK (bucket=date_trunc(CASE WHEN daily THEN 'day' ELSE 'hour' END,bucket)),
    entries bigint NOT NULL,
    available_delta numeric NOT NULL,
    reserved_delta numeric NOT NULL,
    refund_reserved_delta numeric NOT NULL,
    credited_micro_usd numeric NOT NULL,
    debited_micro_usd numeric NOT NULL,
    CHECK (available_delta+reserved_delta=credited_micro_usd-debited_micro_usd),
    PRIMARY KEY(month_utc,workspace_id,daily,bucket)
) PARTITION BY LIST(month_utc);

DO $$
BEGIN
    FOR m IN 1..12 LOOP
        EXECUTE format('CREATE TABLE relay_hosted.usage_periods_%s PARTITION OF relay_hosted.usage_periods FOR VALUES IN (%s)',m,m);
        EXECUTE format('CREATE TABLE relay_hosted.wallet_periods_%s PARTITION OF relay_hosted.wallet_periods FOR VALUES IN (%s)',m,m);
        EXECUTE format('REVOKE ALL ON relay_hosted.usage_periods_%s,relay_hosted.wallet_periods_%s FROM PUBLIC',m,m);
    END LOOP;
END $$;
CREATE INDEX usage_period_expiry ON relay_hosted.usage_periods(daily,bucket);
CREATE INDEX wallet_period_expiry ON relay_hosted.wallet_periods(daily,bucket);

-- Coalesce changes without storing request IDs. Staging changes the primary
-- key in a short transaction. New writes can mark the same hour while the
-- previous batch is calculating. Only the committed batch can be consumed.
CREATE TABLE relay_hosted.usage_period_jobs (
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces(id),
    bucket timestamp NOT NULL,
    staged boolean NOT NULL DEFAULT false,
    due_at timestamptz NOT NULL,
    PRIMARY KEY(workspace_id,bucket,staged)
);
CREATE INDEX usage_period_due ON relay_hosted.usage_period_jobs(staged,due_at);
CREATE TABLE relay_hosted.usage_period_backfill (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    workspace_id uuid NOT NULL,
    before_at timestamptz NOT NULL
);
REVOKE ALL ON relay_hosted.usage_periods,relay_hosted.wallet_periods,
    relay_hosted.usage_period_jobs,relay_hosted.usage_period_backfill FROM PUBLIC;

CREATE FUNCTION relay_hosted.mark_usage_period(space uuid, stamp timestamptz) RETURNS void
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE at_utc timestamp:=stamp AT TIME ZONE 'UTC';
    hour_utc timestamp:=date_trunc('hour',statement_timestamp() AT TIME ZONE 'UTC');
    target timestamp;
BEGIN
    IF at_utc<date_trunc('day',hour_utc)-interval '364 days' THEN RETURN; END IF;
    target:=CASE WHEN at_utc<hour_utc-interval '719 hours' THEN date_trunc('day',at_utc)
        ELSE date_trunc('hour',at_utc) END;
    LOOP
        -- The stage pass skips in-flight writers. ON CONFLICT DO NOTHING
        -- alone could lose a change if staging committed before this writer.
        PERFORM FROM relay_hosted.usage_period_jobs j
            WHERE (j.workspace_id,j.bucket,j.staged)=(space,target,false) FOR KEY SHARE;
        IF FOUND THEN RETURN; END IF;
        INSERT INTO relay_hosted.usage_period_jobs(workspace_id,bucket,due_at)
            VALUES(space,target,statement_timestamp()+CASE WHEN target=hour_utc
                THEN interval '15 seconds' ELSE interval '0 seconds' END)
            ON CONFLICT DO NOTHING;
        IF FOUND THEN RETURN; END IF;
    END LOOP;
END $$;

-- Reuse the receipt invalidation triggers. A credit touches two different
-- periods; funding, refunds and other journal moves only touch the ledger.
CREATE OR REPLACE FUNCTION relay_hosted.notify_usage() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE space uuid; started timestamptz;
BEGIN
    IF TG_TABLE_NAME='request_diagnostics' THEN
        PERFORM pg_notify('relay_usage_changed','');
        RETURN NULL;
    ELSIF TG_TABLE_NAME='text_requests' THEN
        space:=NEW.workspace_id;
        started:=NEW.started_at;
    ELSE
        IF TG_TABLE_NAME='journal_transactions' THEN
            PERFORM relay_hosted.mark_usage_period(NEW.workspace_id,NEW.created_at);
            IF NEW.operation_kind<>'request_credit' THEN RETURN NULL; END IF;
        END IF;
        SELECT r.workspace_id,r.started_at INTO space,started FROM relay_hosted.text_requests r WHERE r.id=NEW.request_id;
    END IF;
    IF space IS NOT NULL THEN
        PERFORM relay_hosted.mark_usage_period(space,started);
        PERFORM pg_notify('relay_usage_changed',relay_hosted.usage_signal_scope(space));
    END IF;
    RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER notify_usage_credit AFTER INSERT ON relay_hosted.journal_transactions
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();

-- Scan occupied windows, not every historical request. These two seeks use
-- text_history and journal_wallet_history. A new workspace or a change behind
-- the cursor is covered by the write triggers above.
INSERT INTO relay_hosted.usage_period_backfill(workspace_id,before_at)
    SELECT id,clock_timestamp() FROM relay_hosted.workspaces ORDER BY id LIMIT 1;
CREATE FUNCTION relay_hosted.seed_usage_periods() RETURNS boolean
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE page relay_hosted.usage_period_backfill; newest timestamptz; stamp timestamp;
    hour_utc timestamp:=date_trunc('hour',statement_timestamp() AT TIME ZONE 'UTC');
    first_at timestamptz:=(date_trunc('day',hour_utc)-interval '364 days') AT TIME ZONE 'UTC';
BEGIN
    SELECT * INTO page FROM relay_hosted.usage_period_backfill FOR UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    FOR n IN 1..32 LOOP
        SELECT greatest(
            (SELECT started_at FROM relay_hosted.text_requests WHERE workspace_id=page.workspace_id
                AND started_at>=first_at AND started_at<page.before_at ORDER BY started_at DESC LIMIT 1),
            (SELECT created_at FROM relay_hosted.journal_transactions WHERE workspace_id=page.workspace_id
                AND created_at>=first_at AND created_at<page.before_at ORDER BY created_at DESC LIMIT 1)
        ) INTO newest;
        IF newest IS NULL THEN
            SELECT id INTO page.workspace_id FROM relay_hosted.workspaces WHERE id>page.workspace_id ORDER BY id LIMIT 1;
            IF NOT FOUND THEN
                DELETE FROM relay_hosted.usage_period_backfill;
                RETURN true;
            END IF;
            page.before_at:=clock_timestamp();
        ELSE
            PERFORM relay_hosted.mark_usage_period(page.workspace_id,newest);
            stamp:=newest AT TIME ZONE 'UTC';
            page.before_at:=date_trunc(CASE WHEN stamp<hour_utc-interval '719 hours' THEN 'day' ELSE 'hour' END,stamp)
                AT TIME ZONE 'UTC';
        END IF;
    END LOOP;
    UPDATE relay_hosted.usage_period_backfill SET workspace_id=page.workspace_id,before_at=page.before_at;
    RETURN true;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.mark_usage_period(uuid,timestamptz),relay_hosted.seed_usage_periods() FROM PUBLIC;

-- Replace a whole window in one transaction, never add an increment to a
-- previous result. Preserve NULL (unknown) separately from a measured zero.
CREATE FUNCTION relay_hosted.build_usage_period(space uuid, target timestamp, whole_day boolean)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE m smallint:=extract(month FROM target);
    lo timestamptz:=target AT TIME ZONE 'UTC';
    hi timestamptz:=lo+CASE WHEN whole_day THEN interval '24 hours' ELSE interval '1 hour' END;
BEGIN
    DELETE FROM relay_hosted.usage_periods
        WHERE (month_utc,workspace_id,daily,bucket)=(m,space,whole_day,target);
    DELETE FROM relay_hosted.wallet_periods
        WHERE (month_utc,workspace_id,daily,bucket)=(m,space,whole_day,target);

    INSERT INTO relay_hosted.usage_periods
    SELECT m,space,whole_day,target,e.model,count(*),count(*) FILTER (WHERE e.accounting IN ('pending','held')),
        count(*) FILTER (WHERE e.inputs IS NOT NULL AND e.outputs IS NOT NULL),
        count(*) FILTER (WHERE NOT e.late AND NOT e.image_generation AND e.basis IS DISTINCT FROM 'provider_final'
            AND (e.inputs IS NOT NULL OR e.outputs IS NOT NULL)),
        sum(e.inputs) FILTER (WHERE e.outputs IS NOT NULL),sum(e.outputs) FILTER (WHERE e.inputs IS NOT NULL),
        sum(e.cached) FILTER (WHERE e.inputs IS NOT NULL),sum(e.inputs) FILTER (WHERE e.cached IS NOT NULL),
        sum((e.cache->>'write_tokens')::numeric),
        coalesce(sum(e.charged::numeric-coalesce(e.credit,0)) FILTER (WHERE e.close_id IS NOT NULL),0)
    FROM relay_hosted.usage_evidence e WHERE e.workspace_id=space AND e.started_at>=lo AND e.started_at<hi
    GROUP BY e.model;

    INSERT INTO relay_hosted.wallet_periods
    SELECT m,space,whole_day,target,count(*),sum(available),sum(held),sum(refund),
        sum(greatest(0,amount)),sum(greatest(0,-amount))
    FROM (
        SELECT t.id,sum(p.amount_micro_usd) amount,
            sum(CASE WHEN a.account_kind='customer_available' THEN p.amount_micro_usd ELSE 0 END) available,
            sum(CASE WHEN a.account_kind IN ('customer_reserved','customer_refund_reserved')
                THEN p.amount_micro_usd ELSE 0 END) held,
            sum(CASE WHEN a.account_kind='customer_refund_reserved' THEN p.amount_micro_usd ELSE 0 END) refund
        FROM relay_hosted.journal_transactions t JOIN relay_hosted.journal_postings p ON p.transaction_id=t.id
        JOIN relay_hosted.ledger_accounts a ON a.id=p.account_id AND a.workspace_id=t.workspace_id
        WHERE t.workspace_id=space AND t.created_at>=lo AND t.created_at<hi GROUP BY t.id
    ) changes HAVING count(*)>0;
END $$;

CREATE FUNCTION relay_hosted.refresh_usage_period(space uuid, target timestamp)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE day_utc timestamp:=date_trunc('day',target);
    hour_utc timestamp:=date_trunc('hour',statement_timestamp() AT TIME ZONE 'UTC');
    oldest timestamp:=hour_utc-interval '719 hours';
    m smallint:=extract(month FROM target);
BEGIN
    IF day_utc<date_trunc('day',hour_utc)-interval '364 days' THEN RETURN; END IF;
    IF target>=oldest THEN PERFORM relay_hosted.build_usage_period(space,target,false); END IF;
    IF day_utc<oldest THEN
        -- A late correction can affect a day for which some or all hourly
        -- rows have already expired. They must never stand in for a full day.
        PERFORM relay_hosted.build_usage_period(space,day_utc,true);
        RETURN;
    END IF;
    DELETE FROM relay_hosted.usage_periods WHERE (month_utc,workspace_id,daily,bucket)=(m,space,true,day_utc);
    DELETE FROM relay_hosted.wallet_periods WHERE (month_utc,workspace_id,daily,bucket)=(m,space,true,day_utc);
    INSERT INTO relay_hosted.usage_periods
    SELECT m,space,true,day_utc,model,sum(requests),sum(unsettled),sum(samples),sum(partial_samples),
        sum(inputs),sum(outputs),sum(cached),sum(cached_base),sum(writes),sum(spend_micro_usd)
    FROM relay_hosted.usage_periods WHERE month_utc=m AND workspace_id=space AND NOT daily
        AND bucket>=day_utc AND bucket<day_utc+interval '1 day' GROUP BY model;
    INSERT INTO relay_hosted.wallet_periods
    SELECT m,space,true,day_utc,sum(entries),sum(available_delta),sum(reserved_delta),sum(refund_reserved_delta),
        sum(credited_micro_usd),sum(debited_micro_usd)
    FROM relay_hosted.wallet_periods WHERE month_utc=m AND workspace_id=space AND NOT daily
        AND bucket>=day_utc AND bucket<day_utc+interval '1 day' HAVING count(*)>0;
END $$;

CREATE FUNCTION relay_hosted.trim_usage_periods() RETURNS void
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE hourly timestamp:=date_trunc('hour',statement_timestamp() AT TIME ZONE 'UTC')-interval '719 hours';
    days timestamp:=date_trunc('day',statement_timestamp() AT TIME ZONE 'UTC')-interval '364 days';
    by_day boolean; cutoff timestamp;
BEGIN
    FOREACH by_day IN ARRAY ARRAY[false,true] LOOP
        cutoff:=CASE WHEN by_day THEN days ELSE hourly END;
        WITH expired AS MATERIALIZED (
            SELECT month_utc,workspace_id,bucket,model FROM relay_hosted.usage_periods
            WHERE daily=by_day AND bucket<cutoff ORDER BY bucket LIMIT 512 FOR UPDATE SKIP LOCKED
        )
        DELETE FROM relay_hosted.usage_periods p USING expired e
        WHERE (p.month_utc,p.workspace_id,p.daily,p.bucket,p.model)=(e.month_utc,e.workspace_id,by_day,e.bucket,e.model);
        WITH expired AS MATERIALIZED (
            SELECT month_utc,workspace_id,bucket FROM relay_hosted.wallet_periods
            WHERE daily=by_day AND bucket<cutoff ORDER BY bucket LIMIT 512 FOR UPDATE SKIP LOCKED
        )
        DELETE FROM relay_hosted.wallet_periods p USING expired e
        WHERE (p.month_utc,p.workspace_id,p.daily,p.bucket)=(e.month_utc,e.workspace_id,by_day,e.bucket);
    END LOOP;
END $$;

-- Only one projector may rebuild the day from its hours. A process crash
-- rolls back both the replacement and its acknowledgement. Writers never
-- wait for a scan of the usage or wallet history. NULL means the affected
-- window remains dirty and was deferred, not an empty or successful pass.
CREATE FUNCTION relay_hosted.maintain_usage_periods() RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' SET lock_timeout TO '200ms' AS $$
DECLARE job relay_hosted.usage_period_jobs; advanced boolean;
BEGIN
    IF NOT pg_try_advisory_xact_lock(98653252,0) THEN RETURN false; END IF;
    SELECT * INTO job FROM relay_hosted.usage_period_jobs WHERE staged
        AND due_at<=statement_timestamp() ORDER BY due_at LIMIT 1 FOR UPDATE SKIP LOCKED;
    IF FOUND THEN
        BEGIN
            PERFORM relay_hosted.refresh_usage_period(job.workspace_id,job.bucket);
        EXCEPTION WHEN data_exception OR integrity_constraint_violation OR lock_not_available THEN
            UPDATE relay_hosted.usage_period_jobs SET due_at=clock_timestamp()+interval '1 minute'
                WHERE workspace_id=job.workspace_id AND bucket=job.bucket AND staged;
            RETURN NULL;
        END;
        DELETE FROM relay_hosted.usage_period_jobs WHERE workspace_id=job.workspace_id AND bucket=job.bucket AND staged;
        RETURN true;
    END IF;

    PERFORM relay_hosted.trim_usage_periods();
    advanced:=relay_hosted.seed_usage_periods();
    WITH ready AS MATERIALIZED (
        SELECT q.workspace_id,q.bucket FROM relay_hosted.usage_period_jobs q
        WHERE NOT q.staged AND q.due_at<=statement_timestamp()
            AND NOT EXISTS(SELECT FROM relay_hosted.usage_period_jobs p
                WHERE (p.workspace_id,p.bucket,p.staged)=(q.workspace_id,q.bucket,true))
        ORDER BY q.due_at LIMIT 64 FOR UPDATE OF q SKIP LOCKED
    )
    UPDATE relay_hosted.usage_period_jobs w SET staged=true FROM ready r
        WHERE (w.workspace_id,w.bucket,w.staged)=(r.workspace_id,r.bucket,false);
    RETURN FOUND OR advanced;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.build_usage_period(uuid,timestamp,boolean),
    relay_hosted.refresh_usage_period(uuid,timestamp),relay_hosted.trim_usage_periods(),
    relay_hosted.maintain_usage_periods() FROM PUBLIC;
