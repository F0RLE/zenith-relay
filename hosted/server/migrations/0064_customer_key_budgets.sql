-- A request belongs to its admission month, even if reconciliation crosses midnight.
ALTER TABLE relay_hosted.customer_keys
    ADD COLUMN monthly_limit_micro_usd bigint CHECK (monthly_limit_micro_usd > 0),
    ADD COLUMN requested_limit_micro_usd bigint CHECK (requested_limit_micro_usd > 0),
    ADD COLUMN budget_revision bigint NOT NULL DEFAULT 0 CHECK (budget_revision >= 0);

CREATE TABLE relay_hosted.key_months (
    key_id uuid NOT NULL REFERENCES relay_hosted.customer_keys(id),
    month_utc date NOT NULL,
    charged numeric(40,0) NOT NULL CHECK (charged >= 0),
    reserved numeric(40,0) NOT NULL CHECK (reserved >= 0),
    PRIMARY KEY (key_id,month_utc)
);

-- Serialize the initial snapshot with both admission and settlement. Keep older
-- open holds so their eventual release never touches the current month.
LOCK TABLE relay_hosted.text_requests IN SHARE ROW EXCLUSIVE MODE;
INSERT INTO relay_hosted.key_months
SELECT key_id,date_trunc('month',started_at AT TIME ZONE 'UTC')::date,
    coalesce(sum(charged),0),coalesce(sum(held) FILTER (WHERE closed_at IS NULL),0)
FROM relay_hosted.text_requests
WHERE closed_at IS NULL OR started_at >= date_trunc('month',statement_timestamp(),'UTC')
GROUP BY 1,2;

CREATE FUNCTION relay_hosted.account_key_month() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE period date := date_trunc('month',NEW.started_at AT TIME ZONE 'UTC')::date;
    cap bigint; committed numeric;
BEGIN
    IF TG_OP='INSERT' THEN
        -- Lock against limit edits, then atomically include concurrent reservations.
        SELECT monthly_limit_micro_usd INTO STRICT cap FROM relay_hosted.customer_keys
            WHERE id=NEW.key_id AND workspace_id=NEW.workspace_id FOR SHARE;
        INSERT INTO relay_hosted.key_months AS m (key_id,month_utc,charged,reserved)
            VALUES(NEW.key_id,period,coalesce(NEW.charged,0),CASE WHEN NEW.closed_at IS NULL THEN NEW.held ELSE 0 END)
            ON CONFLICT (key_id,month_utc) DO UPDATE
            SET reserved=m.reserved+excluded.reserved,charged=m.charged+excluded.charged
            RETURNING charged+reserved INTO committed;
        IF committed>cap THEN
            -- Roll back the whole claim (including any wallet or routing changes).
            RAISE EXCEPTION USING ERRCODE='RK001', MESSAGE='key monthly limit exceeded';
        END IF;
    ELSE
        UPDATE relay_hosted.key_months SET reserved=reserved-OLD.held,charged=charged+NEW.charged
            WHERE key_id=NEW.key_id AND month_utc=period;
        IF NOT FOUND THEN RAISE EXCEPTION 'missing key reservation'; END IF;
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER reserve_key_month AFTER INSERT ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.account_key_month();
CREATE TRIGGER settle_key_month AFTER UPDATE OF closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND NEW.closed_at IS NOT NULL)
    EXECUTE FUNCTION relay_hosted.account_key_month();

CREATE OR REPLACE FUNCTION relay_hosted.key_summary(k relay_hosted.customer_keys, scope uuid) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT jsonb_build_object('id',k.id,'operation_id',k.issue_operation,'name',k.label,
        'prefix','rlk_'||left(replace(k.id::text,'-',''),12),'replaces_key_id',k.replaces,
        'expires_at_s',floor(extract(epoch FROM k.expires_at))::bigint,
        'allowed_models',k.allowed_models,'model_policy_revision',k.model_policy_revision::text,
        'monthly_limit_micro_usd',k.monthly_limit_micro_usd::text,'budget_revision',k.budget_revision::text,
        'month_utc',to_char(p.period,'YYYY-MM'),'month_charged_micro_usd',coalesce(m.charged,0)::text,
        'month_reserved_micro_usd',coalesce(m.reserved,0)::text,
        'last_request_at_s',(SELECT floor(extract(epoch FROM r.started_at))::bigint
            FROM relay_hosted.text_requests r WHERE r.workspace_id=k.workspace_id AND r.key_id=k.id
            ORDER BY r.started_at DESC LIMIT 1),
        'status',CASE WHEN k.revoked_at IS NOT NULL OR NOT EXISTS(
            SELECT FROM relay_hosted.workspaces w JOIN relay_hosted.users u ON u.id=w.owner_user_id
            WHERE w.id=k.workspace_id AND u.authorization_epoch=k.user_epoch) THEN 'revoked'
            WHEN k.scope_id<>scope OR k.expires_at<=statement_timestamp() THEN 'expired'
            WHEN k.paused_at IS NOT NULL THEN 'paused' ELSE 'active' END)
    FROM (SELECT date_trunc('month',statement_timestamp() AT TIME ZONE 'UTC')::date period) p
    LEFT JOIN relay_hosted.key_months m ON m.key_id=k.id AND m.month_utc=p.period
$$;

-- Keep all issuance paths (including older clients) on the same inheritance rule.
CREATE FUNCTION relay_hosted.inherit_key_budget() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    SELECT monthly_limit_micro_usd INTO STRICT NEW.monthly_limit_micro_usd
        FROM relay_hosted.customer_keys WHERE id=NEW.replaces AND workspace_id=NEW.workspace_id FOR SHARE;
    RETURN NEW;
END $$;
CREATE TRIGGER inherit_key_budget BEFORE INSERT ON relay_hosted.customer_keys
    FOR EACH ROW WHEN (NEW.replaces IS NOT NULL) EXECUTE FUNCTION relay_hosted.inherit_key_budget();

CREATE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea, models text[], requested_limit bigint)
    RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE k relay_hosted.customer_keys;
BEGIN
    IF requested_limit<=0 OR (original IS NOT NULL AND requested_limit IS NOT NULL) THEN
        outcome:='conflict'; RETURN NEXT; RETURN;
    END IF;
    SELECT r.outcome,r.summary INTO STRICT outcome,summary
        FROM relay_hosted.issue_customer_key(origin,provider,binding,token,op,name,original,requested,new_id,new_verifier,models) r;
    IF outcome='issued' AND requested_limit IS NOT NULL THEN
        UPDATE relay_hosted.customer_keys SET monthly_limit_micro_usd=requested_limit,requested_limit_micro_usd=requested_limit
            WHERE id=new_id RETURNING * INTO STRICT k;
        summary:=relay_hosted.key_summary(k,k.scope_id);
    ELSIF outcome='existing' AND EXISTS(SELECT FROM relay_hosted.customer_keys
        WHERE id=(summary->>'id')::uuid AND requested_limit_micro_usd IS DISTINCT FROM requested_limit) THEN
        outcome:='conflict'; summary:=NULL;
    END IF;
    RETURN NEXT;
END $$;

CREATE FUNCTION relay_hosted.change_customer_key_budget(origin text, provider uuid, binding bytea, token bytea,
    kid uuid, expected bigint, cap bigint) RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806 OR cap<=0
        THEN outcome:='conflict'; RETURN NEXT; RETURN; END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    SELECT x.* INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=kid FOR NO KEY UPDATE;
    IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
    IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
        OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch)
        OR (k.budget_revision<>expected AND NOT (k.budget_revision=expected+1 AND k.monthly_limit_micro_usd IS NOT DISTINCT FROM cap))
        THEN outcome:='conflict'; RETURN NEXT; RETURN;
    END IF;
    IF k.monthly_limit_micro_usd IS DISTINCT FROM cap THEN
        UPDATE relay_hosted.customer_keys x SET monthly_limit_micro_usd=cap,budget_revision=expected+1
            WHERE x.id=kid RETURNING x.* INTO k;
    END IF;
    outcome:='updated'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;

REVOKE ALL ON relay_hosted.key_months FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.account_key_month(), relay_hosted.inherit_key_budget(),
    relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea,text[],bigint),
    relay_hosted.change_customer_key_budget(text,uuid,bytea,bytea,uuid,bigint,bigint) FROM PUBLIC;
