-- Image expenses are confirmed independently of the customer charge. Roll
-- up both these and periodic probes on write, not on each dashboard refresh.
LOCK TABLE relay_hosted.journal_postings,relay_hosted.image_purchase_attempts,
    relay_hosted.image_purchase_results,relay_hosted.source_probe_attempts IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE relay_hosted.economic_days ADD COLUMN probes numeric NOT NULL DEFAULT 0;
ALTER TABLE relay_hosted.image_purchase_attempts ADD COLUMN claimed_at timestamptz;
ALTER TABLE relay_hosted.image_purchase_attempts ALTER COLUMN claimed_at SET DEFAULT clock_timestamp();

-- Image offers have their own source rather than a text purchase attempt.
WITH images AS (
    SELECT (t.created_at AT TIME ZONE 'UTC')::date day_utc,o.source_id,o.model,sum(p.amount_micro_usd) revenue
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    JOIN relay_hosted.journal_transactions t ON t.request_id=r.id
    JOIN relay_hosted.journal_postings p ON p.transaction_id=t.id AND p.sequence=3
    WHERE r.image_generation AND t.operation_kind IN ('request_close','request_credit') GROUP BY 1,2,3
), changes AS (
    SELECT * FROM images UNION ALL
    SELECT day_utc,NULL::uuid,model,-sum(revenue) FROM images GROUP BY day_utc,model
)
INSERT INTO relay_hosted.economic_days AS d(day_utc,source_id,model,revenue)
SELECT * FROM changes ON CONFLICT(day_utc,source_id,model) DO UPDATE SET revenue=d.revenue+excluded.revenue;

CREATE FUNCTION relay_hosted.project_daily_revenue() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    INSERT INTO relay_hosted.economic_days AS d(day_utc,source_id,model,revenue)
    SELECT (t.created_at AT TIME ZONE 'UTC')::date,CASE WHEN r.image_generation THEN o.source_id ELSE i.source_id END,
        o.model,NEW.amount_micro_usd
    FROM relay_hosted.journal_transactions t JOIN relay_hosted.text_requests r ON r.id=t.request_id
    JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
    WHERE t.id=NEW.transaction_id AND t.operation_kind IN ('request_close','request_credit')
    ON CONFLICT(day_utc,source_id,model) DO UPDATE SET revenue=d.revenue+excluded.revenue;
    RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER economic_daily_revenue AFTER INSERT ON relay_hosted.journal_postings
    FOR EACH ROW WHEN (NEW.sequence=3) EXECUTE FUNCTION relay_hosted.project_daily_revenue();

CREATE VIEW relay_hosted.image_economic_entries AS
SELECT a.id,a.source_id,coalesce(o.model,'image-probe') model,
    relay_hosted.purchase_day(a.month_utc,coalesce(a.claimed_at,r.claimed_at,o.created_at)) day_utc,
    a.offer_id IS NULL probe,r.execution='failed' failed
FROM relay_hosted.image_purchase_attempts a
LEFT JOIN relay_hosted.text_requests r ON r.id=a.id AND a.offer_id IS NOT NULL
LEFT JOIN relay_hosted.text_offers o ON o.id=coalesce(a.offer_id,a.id);

INSERT INTO relay_hosted.economic_days AS d(day_utc,source_id,model,purchase,probes,failed_purchase,missing)
SELECT day_utc,source_id,model,sum(cost),sum(probes),sum(failed),sum(missing) FROM (
    SELECT a.day_utc,a.source_id,a.model,coalesce(p.actual_micro_usd,0) cost,
        CASE WHEN a.probe THEN coalesce(p.actual_micro_usd,0) ELSE 0 END probes,
        CASE WHEN a.failed THEN coalesce(p.actual_micro_usd,0) ELSE 0 END failed,
        (NOT a.probe AND p.attempt_id IS NULL)::int missing
    FROM relay_hosted.image_economic_entries a LEFT JOIN relay_hosted.image_purchase_results p ON p.attempt_id=a.id
    UNION ALL
    SELECT relay_hosted.purchase_day(a.month_utc,a.claimed_at),a.source_id,i.model,coalesce(a.valued_micro_usd,0),
        coalesce(a.valued_micro_usd,0),0,(a.valued_micro_usd IS NULL)::int
    FROM relay_hosted.source_probe_attempts a JOIN relay_hosted.text_inventory i ON a.item=i.id WHERE a.finished_at IS NOT NULL
) entries GROUP BY day_utc,source_id,model
ON CONFLICT(day_utc,source_id,model) DO UPDATE SET purchase=d.purchase+excluded.purchase,
    probes=d.probes+excluded.probes,failed_purchase=d.failed_purchase+excluded.failed_purchase,missing=d.missing+excluded.missing;

CREATE FUNCTION relay_hosted.project_media_expense() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE day date; src uuid; label text; actual numeric:=0; lost numeric:=0; probe numeric:=0; absent integer:=0;
BEGIN
    IF TG_TABLE_NAME='source_probe_attempts' THEN
        SELECT i.model INTO STRICT label FROM relay_hosted.text_inventory i WHERE i.id=NEW.item;
        day:=relay_hosted.purchase_day(NEW.month_utc,NEW.claimed_at);
        src:=NEW.source_id;
        actual:=coalesce(NEW.valued_micro_usd,0);
        probe:=actual;
        absent:=CASE WHEN OLD.finished_at IS NOT NULL THEN -1 ELSE (NEW.valued_micro_usd IS NULL)::integer END;
    ELSIF TG_TABLE_NAME='image_purchase_attempts' THEN
        IF NEW.offer_id IS NULL THEN RETURN NULL; END IF;
        SELECT o.model INTO STRICT label FROM relay_hosted.text_offers o WHERE o.id=NEW.offer_id;
        day:=relay_hosted.purchase_day(NEW.month_utc,NEW.claimed_at);
        src:=NEW.source_id;
        absent:=1;
    ELSE
        actual:=NEW.actual_micro_usd;
        SELECT a.day_utc,a.source_id,a.model,CASE WHEN a.probe THEN actual ELSE 0 END,
            CASE WHEN a.failed THEN actual ELSE 0 END,CASE WHEN a.probe THEN 0 ELSE -1 END
        INTO STRICT day,src,label,probe,lost,absent FROM relay_hosted.image_economic_entries a WHERE a.id=NEW.attempt_id;
    END IF;
    INSERT INTO relay_hosted.economic_days AS d(day_utc,source_id,model,purchase,probes,failed_purchase,missing)
    VALUES(day,src,label,actual,probe,lost,absent)
    ON CONFLICT(day_utc,source_id,model) DO UPDATE SET purchase=d.purchase+excluded.purchase,probes=d.probes+excluded.probes,
        failed_purchase=d.failed_purchase+excluded.failed_purchase,missing=d.missing+excluded.missing;
    RETURN NULL;
END $$;
CREATE TRIGGER economic_image_reserve AFTER INSERT ON relay_hosted.image_purchase_attempts
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.project_media_expense();
CREATE TRIGGER economic_image_result AFTER INSERT ON relay_hosted.image_purchase_results
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.project_media_expense();
CREATE TRIGGER economic_probe_result AFTER UPDATE OF finished_at,valued_micro_usd ON relay_hosted.source_probe_attempts
    FOR EACH ROW WHEN (NEW.finished_at IS NOT NULL AND (OLD.finished_at IS NULL OR
        OLD.valued_micro_usd IS NULL AND NEW.valued_micro_usd IS NOT NULL))
    EXECUTE FUNCTION relay_hosted.project_media_expense();
REVOKE ALL ON FUNCTION relay_hosted.project_daily_revenue(),relay_hosted.project_media_expense() FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.owner_economics(origin text, tag bytea, period date) RETURNS jsonb
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE totals jsonb; iid uuid;
BEGIN
    totals:=relay_hosted.economics_totals(origin,tag,period);
    IF totals IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (WITH grouped AS (
        SELECT CASE WHEN grouping(model)=0 THEN 'model' WHEN grouping(day_utc)=0 THEN 'day' ELSE 'source' END kind,
            source_id,model,day_utc,sum(revenue) revenue,sum(purchase) purchase,sum(failed_purchase) failed,
            sum(missing) missing,sum(probes) probes
        FROM relay_hosted.economic_days
        WHERE day_utc>=period AND day_utc<period+interval '1 month' AND (revenue<>0 OR purchase<>0 OR missing<>0)
        GROUP BY GROUPING SETS ((source_id),(model),(day_utc))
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
