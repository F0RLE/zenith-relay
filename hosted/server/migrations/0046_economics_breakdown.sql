-- Group by the actual purchase, never by the source used as a price template.
-- Revenue belongs to the posting day, expense to the original purchase period.
CREATE TABLE relay_hosted.economic_days (
    day_utc date NOT NULL,
    source_id uuid,
    model text COLLATE "C" NOT NULL,
    revenue numeric NOT NULL DEFAULT 0,
    purchase numeric NOT NULL DEFAULT 0,
    failed_purchase numeric NOT NULL DEFAULT 0,
    missing bigint NOT NULL DEFAULT 0,
    UNIQUE NULLS NOT DISTINCT (day_utc,source_id,model)
);

ALTER TABLE relay_hosted.subscription_expenses ADD COLUMN account_id uuid;
CREATE INDEX source_probe_month ON relay_hosted.source_probe_attempts(installation_id,month_utc);

CREATE FUNCTION relay_hosted.purchase_day(period date, claimed timestamptz) RETURNS date
    LANGUAGE sql IMMUTABLE SET search_path TO 'pg_catalog' AS $$
    SELECT CASE WHEN date_trunc('month',claimed AT TIME ZONE 'UTC')::date=period
        THEN (claimed AT TIME ZONE 'UTC')::date ELSE period END
$$;

LOCK TABLE relay_hosted.text_requests,relay_hosted.text_purchase_results,
    relay_hosted.journal_postings IN SHARE ROW EXCLUSIVE MODE;

INSERT INTO relay_hosted.economic_days(day_utc,source_id,model,revenue,purchase,failed_purchase,missing)
SELECT day_utc,source_id,model,sum(revenue),sum(cost),sum(failed),sum(missing) FROM (
    SELECT (t.created_at AT TIME ZONE 'UTC')::date day_utc,i.source_id,o.model,p.amount_micro_usd revenue,
        0::numeric cost,0::numeric failed,0 missing
    FROM relay_hosted.journal_postings p JOIN relay_hosted.journal_transactions t ON t.id=p.transaction_id
    JOIN relay_hosted.ledger_accounts l ON l.id=p.account_id AND l.account_kind='inference_revenue'
    JOIN relay_hosted.text_requests r ON r.id=t.request_id JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
    WHERE t.operation_kind IN ('request_close','request_credit')
    UNION ALL
    SELECT relay_hosted.purchase_day(a.month_utc,r.claimed_at),i.source_id,i.model,0,
        coalesce(p.valued_micro_usd,0),CASE WHEN r.execution='failed' THEN coalesce(p.valued_micro_usd,0) ELSE 0 END,
        (p.attempt_id IS NULL)::integer
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
    JOIN relay_hosted.text_inventory i ON i.id=a.item LEFT JOIN relay_hosted.text_purchase_results p USING(attempt_id)
    WHERE r.closed_at IS NOT NULL
) entries GROUP BY day_utc,source_id,model;

CREATE FUNCTION relay_hosted.project_economic_day() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE target uuid; amount numeric; lost numeric; absent bigint; day date; label text;
BEGIN
    IF TG_TABLE_NAME='journal_postings' THEN
        SELECT (t.created_at AT TIME ZONE 'UTC')::date,i.source_id,o.model INTO day,target,label
        FROM relay_hosted.journal_transactions t JOIN relay_hosted.text_requests r ON r.id=t.request_id
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE t.id=NEW.transaction_id AND t.operation_kind IN ('request_close','request_credit');
        IF FOUND THEN
            INSERT INTO relay_hosted.economic_days AS d(day_utc,source_id,model,revenue)
                VALUES(day,target,label,NEW.amount_micro_usd)
                ON CONFLICT(day_utc,source_id,model) DO UPDATE SET revenue=d.revenue+excluded.revenue;
        END IF;
        RETURN NULL;
    END IF;
    -- A complete observation can arrive after close. The request row lock
    -- serializes the two paths and the purchase result is insert-only.
    SELECT relay_hosted.purchase_day(a.month_utc,r.claimed_at),i.source_id,i.model,
        coalesce(p.valued_micro_usd,0),CASE WHEN r.execution='failed' THEN coalesce(p.valued_micro_usd,0) ELSE 0 END,
        CASE WHEN TG_TABLE_NAME='text_purchase_results' THEN -1 ELSE (p.attempt_id IS NULL)::integer END
    INTO day,target,label,amount,lost,absent
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
    JOIN relay_hosted.text_inventory i ON i.id=a.item LEFT JOIN relay_hosted.text_purchase_results p USING(attempt_id)
    WHERE a.attempt_id=NEW.attempt_id AND r.closed_at IS NOT NULL;
    IF FOUND THEN
        INSERT INTO relay_hosted.economic_days AS d(day_utc,source_id,model,purchase,failed_purchase,missing)
            VALUES(day,target,label,amount,lost,absent)
            ON CONFLICT(day_utc,source_id,model) DO UPDATE SET purchase=d.purchase+excluded.purchase,
                failed_purchase=d.failed_purchase+excluded.failed_purchase,missing=d.missing+excluded.missing;
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER economic_daily_revenue AFTER INSERT ON relay_hosted.journal_postings
    FOR EACH ROW WHEN (NEW.sequence=3) EXECUTE FUNCTION relay_hosted.project_economic_day();
CREATE TRIGGER economic_daily_cost AFTER UPDATE OF closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND NEW.closed_at IS NOT NULL AND NEW.claimed_at IS NOT NULL)
    EXECUTE FUNCTION relay_hosted.project_economic_day();
CREATE TRIGGER economic_late_cost AFTER INSERT ON relay_hosted.text_purchase_results
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.project_economic_day();

ALTER FUNCTION relay_hosted.owner_economics(text,bytea,date) RENAME TO economics_totals;
REVOKE ALL ON FUNCTION relay_hosted.economics_totals(text,bytea,date) FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_economics(origin text, tag bytea, period date) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE totals jsonb; iid uuid;
BEGIN
    totals:=relay_hosted.economics_totals(origin,tag,period);
    IF totals IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (WITH facts AS MATERIALIZED (
        SELECT d.day_utc,d.source_id,d.model,d.revenue,d.purchase,d.failed_purchase,d.missing,0::numeric probes
        FROM relay_hosted.economic_days d WHERE d.day_utc>=period AND d.day_utc<period+interval '1 month'
        UNION ALL
        SELECT relay_hosted.purchase_day(a.month_utc,a.claimed_at),a.source_id,i.model,0,coalesce(a.valued_micro_usd,0),
            0,(a.valued_micro_usd IS NULL)::int,coalesce(a.valued_micro_usd,0)
        FROM relay_hosted.source_probe_attempts a JOIN relay_hosted.text_inventory i ON a.item=i.id
        WHERE a.installation_id=iid AND a.month_utc=period AND a.finished_at IS NOT NULL
    ), grouped AS (
        SELECT CASE WHEN grouping(model)=0 THEN 'model' WHEN grouping(day_utc)=0 THEN 'day' ELSE 'source' END kind,
            source_id,model,day_utc,sum(revenue) revenue,sum(purchase) purchase,sum(failed_purchase) failed,
            sum(missing) missing,sum(probes) probes
        FROM facts GROUP BY GROUPING SETS ((source_id),(model),(day_utc))
    ), rows AS (
        SELECT g.*,jsonb_build_object('kind',g.kind,'key',coalesce(g.model,g.source_id::text,to_char(g.day_utc,'YYYY-MM-DD')),
            'label',CASE WHEN g.source_id IS NOT NULL THEN (SELECT i.source_label FROM relay_hosted.text_inventory i
                WHERE i.source_id=g.source_id ORDER BY i.checked_at DESC,i.id LIMIT 1) END,
            'revenue',g.revenue::text,'purchase',g.purchase::text,'failed',g.failed::text,
            'missing',g.missing::text,'probes',g.probes::text) AS entry FROM grouped g
    )
    SELECT totals||jsonb_build_object(
        'breakdown',coalesce((SELECT jsonb_agg(entry ORDER BY day_utc,revenue-purchase DESC,model,source_id) FROM rows),'[]'),
        'expenses',coalesce((SELECT jsonb_agg(jsonb_build_object('account_id',account_id,'amount',amount::text,'entries',entries::text)
            ORDER BY amount DESC,account_id) FROM (
                SELECT s.account_id,sum(s.amount_micro_usd) amount,count(*) entries FROM relay_hosted.subscription_expenses s
                WHERE s.installation_id=iid AND s.month_utc=period GROUP BY s.account_id
            ) accounts),'[]')));
END $$;

-- Store an opaque account reference. No credential, email or name is copied
-- into the financial ledger. Removal or transfer cannot erase an expense.
CREATE FUNCTION relay_hosted.record_subscription_expense(origin text, tag bytea, op uuid, period date, amount bigint,
    account uuid, known_account boolean) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; prior relay_hosted.subscription_expenses;
BEGIN
    IF op IS NULL OR amount IS NULL OR period IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR amount NOT BETWEEN 1 AND 1000000000000 OR extract(day FROM period)<>1
        OR period NOT BETWEEN date '2000-01-01' AND date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC')::date
        THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    IF account IS NULL OR known_account IS TRUE THEN
        INSERT INTO relay_hosted.subscription_expenses(operation_id,installation_id,actor_id,month_utc,amount_micro_usd,account_id)
            VALUES(op,iid,sess.user_id,period,amount,account) ON CONFLICT (operation_id) DO NOTHING;
        IF FOUND THEN RETURN 'recorded'; END IF;
    END IF;
    SELECT * INTO prior FROM relay_hosted.subscription_expenses s WHERE s.operation_id=op;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    RETURN CASE WHEN (prior.installation_id,prior.actor_id,prior.month_utc,prior.amount_micro_usd,prior.account_id)
        IS NOT DISTINCT FROM (iid,sess.user_id,period,amount,account) THEN 'recorded' ELSE 'conflict' END;
END $$;
CREATE OR REPLACE FUNCTION relay_hosted.record_subscription_expense(origin text, tag bytea, op uuid, period date, amount bigint)
    RETURNS text LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT relay_hosted.record_subscription_expense($1,$2,$3,$4,$5,NULL,false)
$$;

REVOKE ALL ON FUNCTION relay_hosted.project_economic_day(),relay_hosted.purchase_day(date,timestamptz),
    relay_hosted.owner_economics(text,bytea,date),
    relay_hosted.record_subscription_expense(text,bytea,uuid,date,bigint,uuid,boolean) FROM PUBLIC;
