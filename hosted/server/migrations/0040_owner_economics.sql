CREATE TABLE relay_hosted.inference_revenue_months (
    month_utc date NOT NULL,
    shard smallint NOT NULL CHECK (shard BETWEEN 0 AND 63),
    debits_micro_usd numeric(39,0) NOT NULL CHECK (debits_micro_usd>=0),
    credits_micro_usd numeric(39,0) NOT NULL CHECK (credits_micro_usd>=0),
    PRIMARY KEY (month_utc,shard)
);

-- Backfill and install the trigger under the same lock, without a gap between
-- existing postings and concurrent new settlements.
LOCK TABLE relay_hosted.journal_postings IN SHARE ROW EXCLUSIVE MODE;

INSERT INTO relay_hosted.inference_revenue_months
SELECT date_trunc('month',t.created_at AT TIME ZONE 'UTC')::date,
    (get_byte(uuid_send(t.workspace_id),15)&63)::smallint,
    coalesce(sum(p.amount_micro_usd) FILTER (WHERE p.amount_micro_usd>0),0),
    coalesce(-sum(p.amount_micro_usd) FILTER (WHERE p.amount_micro_usd<0),0)
FROM relay_hosted.ledger_accounts a
JOIN relay_hosted.journal_postings p ON p.account_id=a.id
JOIN relay_hosted.journal_transactions t ON t.id=p.transaction_id
WHERE a.account_kind='inference_revenue' AND t.operation_kind IN ('request_close','request_credit')
GROUP BY 1,2;

CREATE FUNCTION relay_hosted.project_inference_revenue() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF NEW.sequence<>3 OR NOT EXISTS(SELECT FROM relay_hosted.ledger_accounts a
        WHERE a.id=NEW.account_id AND a.account_kind='inference_revenue') THEN RETURN NULL; END IF;
    INSERT INTO relay_hosted.inference_revenue_months AS r(month_utc,shard,debits_micro_usd,credits_micro_usd)
    SELECT date_trunc('month',t.created_at AT TIME ZONE 'UTC')::date,
        (get_byte(uuid_send(t.workspace_id),15)&63)::smallint,
        greatest(NEW.amount_micro_usd,0),greatest(-NEW.amount_micro_usd::numeric,0)
    FROM relay_hosted.journal_transactions t WHERE t.id=NEW.transaction_id AND t.operation_kind IN ('request_close','request_credit')
    ON CONFLICT (month_utc,shard) DO UPDATE SET
        debits_micro_usd=r.debits_micro_usd+excluded.debits_micro_usd,
        credits_micro_usd=r.credits_micro_usd+excluded.credits_micro_usd;
    RETURN NULL;
END $$;

CREATE TRIGGER project_inference_revenue AFTER INSERT ON relay_hosted.journal_postings
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.project_inference_revenue();

CREATE TABLE relay_hosted.subscription_expenses (
    operation_id uuid PRIMARY KEY,
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    actor_id uuid NOT NULL REFERENCES relay_hosted.users(id),
    month_utc date NOT NULL CHECK (extract(day FROM month_utc)=1),
    amount_micro_usd bigint NOT NULL CHECK (amount_micro_usd BETWEEN 1 AND 1000000000000),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX subscription_expenses_month ON relay_hosted.subscription_expenses(installation_id,month_utc);
CREATE INDEX text_purchase_economics_month ON relay_hosted.text_purchase_periods(month_utc);

CREATE FUNCTION relay_hosted.owner_economics(origin text, tag bytea, period date) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid;
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    RETURN (SELECT jsonb_build_object('month',to_char(period,'YYYY-MM'),'currency','USD','precision',6,
        'debits',r.debits::text,'credits',r.credits::text,'purchase',p.purchase::text,'outstanding',p.outstanding::text,
        'unpriced',p.unpriced,'subscriptions',s.expense::text,'subscription_entries',s.entries::text,
        'accounted_margin',(r.debits-r.credits-p.purchase-s.expense)::text)
    FROM (SELECT coalesce(sum(x.debits_micro_usd),0) debits,coalesce(sum(x.credits_micro_usd),0) credits
        FROM relay_hosted.inference_revenue_months x WHERE x.month_utc=period) r,
    (SELECT coalesce(sum(x.accounted_micro_usd),0) purchase, coalesce(sum(x.outstanding_micro_usd),0) outstanding,
        coalesce(bool_or(x.unpriced),false) OR EXISTS(SELECT FROM relay_hosted.source_probe_attempts a
            WHERE a.installation_id=iid AND a.month_utc=period AND a.finished_at IS NOT NULL
            AND a.valued_micro_usd IS NULL) unpriced
        FROM relay_hosted.text_purchase_periods x WHERE x.month_utc=period) p,
    (SELECT coalesce(sum(x.amount_micro_usd),0) expense,count(*) entries
        FROM relay_hosted.subscription_expenses x WHERE x.installation_id=iid AND x.month_utc=period) s);
END $$;

CREATE INDEX source_probe_unpriced ON relay_hosted.source_probe_attempts(installation_id,month_utc)
    WHERE finished_at IS NOT NULL AND valued_micro_usd IS NULL;

CREATE FUNCTION relay_hosted.record_subscription_expense(origin text, tag bytea, op uuid, period date, amount bigint)
    RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; prior relay_hosted.subscription_expenses;
BEGIN
    IF op='00000000-0000-0000-0000-000000000000' OR amount NOT BETWEEN 1 AND 1000000000000
        OR period NOT BETWEEN date '2000-01-01' AND date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC')::date
        OR extract(day FROM period)<>1 THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    INSERT INTO relay_hosted.subscription_expenses(operation_id,installation_id,actor_id,month_utc,amount_micro_usd)
        VALUES(op,iid,sess.user_id,period,amount) ON CONFLICT (operation_id) DO NOTHING;
    IF FOUND THEN RETURN 'recorded'; END IF;
    SELECT * INTO STRICT prior FROM relay_hosted.subscription_expenses s WHERE s.operation_id=op;
    RETURN CASE WHEN (prior.installation_id,prior.actor_id,prior.month_utc,prior.amount_micro_usd)
        =(iid,sess.user_id,period,amount) THEN 'recorded' ELSE 'conflict' END;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.project_inference_revenue(),
    relay_hosted.owner_economics(text,bytea,date),relay_hosted.record_subscription_expense(text,bytea,uuid,date,bigint)
    FROM PUBLIC;
