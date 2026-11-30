CREATE TABLE relay_hosted.referral_program (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    starts_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
INSERT INTO relay_hosted.referral_program DEFAULT VALUES;

ALTER TABLE relay_hosted.customer_referrals ADD COLUMN welcome_bps integer NOT NULL DEFAULT 0
    CHECK (welcome_bps IN (0,500) OR welcome_bps BETWEEN 700 AND 1000);
ALTER TABLE relay_hosted.customer_referral_codes ADD COLUMN partner_override boolean NOT NULL DEFAULT false,
    ADD COLUMN promo_code uuid UNIQUE,
    ADD COLUMN promo_bps integer CHECK (promo_bps BETWEEN 700 AND 1000),
    ADD CHECK (promo_bps IS NULL OR promo_code IS NOT NULL);
CREATE TRIGGER immutable_referral BEFORE UPDATE OR DELETE ON relay_hosted.customer_referrals
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE TABLE relay_hosted.referral_payments (
    payment_id uuid PRIMARY KEY REFERENCES relay_hosted.journal_transactions(payment_id),
    invited_workspace_id uuid NOT NULL REFERENCES relay_hosted.customer_referrals,
    reward_bps integer NOT NULL CHECK (reward_bps BETWEEN 1 AND 10000),
    welcome_bps integer NOT NULL CHECK (welcome_bps IN (0,500) OR welcome_bps BETWEEN 700 AND 1000),
    releases_at timestamptz NOT NULL,
    legacy boolean NOT NULL DEFAULT false
);
INSERT INTO relay_hosted.referral_payments(payment_id,invited_workspace_id,reward_bps,welcome_bps,releases_at,legacy)
    SELECT i.id,a.invited_workspace_id,a.reward_bps,0,j.created_at+interval '168 hours',true
    FROM relay_hosted.customer_referrals a JOIN relay_hosted.journal_transactions j
        ON j.workspace_id=a.invited_workspace_id AND j.operation_kind='payment_credit' AND j.created_at>=a.attributed_at
    JOIN relay_hosted.payment_intents i ON i.id=j.payment_id
    JOIN relay_hosted.merchant_bindings m ON m.id=i.merchant_binding_id AND m.environment='live';
CREATE INDEX referral_payment_customer ON relay_hosted.referral_payments(invited_workspace_id);
CREATE UNIQUE INDEX one_welcome_reward ON relay_hosted.referral_payments(invited_workspace_id) WHERE welcome_bps>0;
CREATE TRIGGER immutable_referral_payment BEFORE UPDATE OR DELETE ON relay_hosted.referral_payments
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE TABLE relay_hosted.referral_payment_evidence (
    payment_id uuid NOT NULL REFERENCES relay_hosted.referral_payments,
    merchant_binding_id uuid NOT NULL REFERENCES relay_hosted.merchant_bindings,
    event_ref relay_hosted.payment_reference NOT NULL,
    revision bigint NOT NULL CHECK (revision>0),
    disputed boolean NOT NULL,
    deducted_micro_usd bigint NOT NULL CHECK (deducted_micro_usd>=0),
    PRIMARY KEY (payment_id, revision),
    UNIQUE (merchant_binding_id, event_ref),
    FOREIGN KEY (merchant_binding_id,payment_id) REFERENCES relay_hosted.payment_intents(merchant_binding_id,id)
);
CREATE TRIGGER immutable_referral_payment_evidence BEFORE UPDATE OR DELETE ON relay_hosted.referral_payment_evidence
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE TABLE relay_hosted.referral_risk_holds (
    payment_id uuid PRIMARY KEY REFERENCES relay_hosted.referral_payments
);

CREATE FUNCTION relay_hosted.referral_share(amount_usd numeric, bps integer)
RETURNS bigint LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT trunc(amount_usd*bps/10000)::bigint
$$;

-- Money paths lock their own API wallet first, then the referring account.
-- No code takes a second API wallet while holding this advisory lock.
CREATE FUNCTION relay_hosted.lock_referral_account(space uuid)
RETURNS void LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    SELECT pg_advisory_xact_lock(hashtextextended(space::text,17491))
$$;

CREATE FUNCTION relay_hosted.referral_posted_payments(space uuid)
RETURNS TABLE(payment_id uuid,invited_workspace_id uuid,releases_at timestamptz,net bigint,reward bigint,
    welcome bigint,frozen boolean)
LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT p.payment_id,p.invited_workspace_id,p.releases_at,n.amount,
        CASE WHEN NOT p.legacy THEN relay_hosted.referral_share(n.amount,p.reward_bps) ELSE 0 END,
        CASE WHEN n.amount>=10000000 THEN least(15000000,relay_hosted.referral_share(n.amount,p.welcome_bps)) ELSE 0 END,
        coalesce(e.disputed,false) OR EXISTS (SELECT FROM relay_hosted.payment_refunds f
            WHERE f.payment_id=p.payment_id AND f.state IN ('queued','reconciling'))
        OR EXISTS (SELECT FROM relay_hosted.referral_risk_holds WHERE payment_id=p.payment_id)
    FROM relay_hosted.customer_referrals a JOIN relay_hosted.referral_payments p USING(invited_workspace_id)
    JOIN relay_hosted.payment_intents i ON i.id=p.payment_id
    LEFT JOIN LATERAL (
        SELECT s.disputed,s.deducted_micro_usd FROM relay_hosted.referral_payment_evidence s
        WHERE s.payment_id=p.payment_id ORDER BY s.revision DESC LIMIT 1
    ) e ON true
    CROSS JOIN LATERAL (
        SELECT greatest(0,i.credit_micro_usd-greatest(coalesce(e.deducted_micro_usd,0),coalesce((
            SELECT sum(f.amount_micro_usd) FROM relay_hosted.payment_refunds f
            JOIN relay_hosted.journal_transactions j ON j.refund_id=f.id AND j.operation_kind='refund_paid'
            WHERE f.payment_id=p.payment_id),0)))::bigint AS amount
    ) n
    WHERE a.inviter_workspace_id=space
$$;

CREATE FUNCTION relay_hosted.referral_level(space uuid, volume numeric)
RETURNS integer LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN volume>=2000000000 OR EXISTS (
        SELECT FROM relay_hosted.customer_referral_codes c WHERE c.workspace_id=space AND c.partner_override
    ) THEN 1000 WHEN volume>=500000000 THEN 700 ELSE 500 END
$$;

CREATE FUNCTION relay_hosted.referral_volume(space uuid, effective_at timestamptz)
RETURNS numeric LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT coalesce(sum(net),0) FROM relay_hosted.referral_posted_payments(space)
    WHERE releases_at<=effective_at AND NOT frozen
$$;

CREATE OR REPLACE FUNCTION relay_hosted.attribute_customer_referral(space uuid, invite uuid, rate integer)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE sponsor uuid; welcome integer;
BEGIN
    IF rate NOT BETWEEN 1 AND 10000 THEN RETURN; END IF;
    -- Opposite manual claims must not both see a graph without the other edge.
    PERFORM pg_advisory_xact_lock(17491,1);
    SELECT c.workspace_id,CASE WHEN c.code=invite THEN 500 ELSE c.promo_bps END INTO sponsor,welcome
    FROM relay_hosted.customer_referral_codes c JOIN relay_hosted.workspaces w ON w.id=c.workspace_id
    JOIN relay_hosted.users u ON u.id=w.owner_user_id
    WHERE (c.code=invite OR (c.promo_code=invite AND c.promo_bps IS NOT NULL))
        AND (c.code=invite OR relay_hosted.referral_level(c.workspace_id,
            relay_hosted.referral_volume(c.workspace_id,clock_timestamp()))=1000)
        AND u.disabled_at IS NULL AND w.id<>space;
    IF sponsor IS NULL OR EXISTS (
        WITH RECURSIVE ancestry(id) AS (
            SELECT sponsor UNION
            SELECT a.inviter_workspace_id FROM relay_hosted.customer_referrals a
                JOIN ancestry p ON a.invited_workspace_id=p.id
        )
        SELECT FROM ancestry WHERE id=space
    ) THEN RETURN; END IF;
    INSERT INTO relay_hosted.customer_referrals(invited_workspace_id,inviter_workspace_id,reward_bps,welcome_bps)
        VALUES(space,sponsor,500,welcome) ON CONFLICT (invited_workspace_id) DO NOTHING;
END $$;

CREATE FUNCTION relay_hosted.referral_claim_open(space uuid)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT EXISTS (SELECT FROM relay_hosted.workspaces w CROSS JOIN relay_hosted.referral_program p
        WHERE w.id=space AND w.created_at>=p.starts_at AND w.created_at>statement_timestamp()-interval '24 hours')
        AND NOT EXISTS (SELECT FROM relay_hosted.customer_referrals a WHERE a.invited_workspace_id=space)
        AND NOT EXISTS (SELECT FROM relay_hosted.journal_transactions j JOIN relay_hosted.payment_intents i ON i.id=j.payment_id
            JOIN relay_hosted.merchant_bindings m ON m.id=i.merchant_binding_id
            WHERE j.workspace_id=space AND j.operation_kind='payment_credit' AND m.environment='live')
$$;

CREATE FUNCTION relay_hosted.claim_customer_referral(origin text,provider uuid,binding bytea,token bytea,invite uuid,rate integer)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; existing bigint;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF rate=0 OR NOT relay_hosted.customer_effects_open(ss.scope_id) THEN RETURN 'closed'; END IF;
    PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=ss.workspace_id FOR NO KEY UPDATE;
    IF ss.expires_at<=clock_timestamp() OR NOT EXISTS (SELECT FROM relay_hosted.configuration_revisions r
        WHERE r.id=ss.scope_id AND r.expires_at>clock_timestamp()) THEN RETURN 'denied'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.customer_referrals a JOIN relay_hosted.customer_referral_codes c
        ON c.workspace_id=a.inviter_workspace_id WHERE a.invited_workspace_id=ss.workspace_id
        AND (c.code=invite OR c.promo_code=invite)) THEN RETURN 'applied'; END IF;
    IF NOT relay_hosted.referral_claim_open(ss.workspace_id) THEN RETURN 'closed'; END IF;
    PERFORM relay_hosted.attribute_customer_referral(ss.workspace_id,invite,rate);
    SELECT count(*) INTO existing FROM relay_hosted.customer_referrals WHERE invited_workspace_id=ss.workspace_id;
    RETURN CASE WHEN existing=1 THEN 'applied' ELSE 'invalid' END;
END $$;

CREATE FUNCTION relay_hosted.referral_welcome_amount(space uuid, credit bigint)
RETURNS bigint LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT coalesce((SELECT least(15000000,relay_hosted.referral_share(credit,a.welcome_bps))
        FROM relay_hosted.customer_referrals a WHERE a.invited_workspace_id=space AND credit>=10000000
        AND a.welcome_bps>0 AND NOT EXISTS (SELECT FROM relay_hosted.referral_payments p
            WHERE p.invited_workspace_id=space AND p.welcome_bps>0)),0)
$$;

REVOKE ALL ON FUNCTION relay_hosted.referral_share(numeric,integer),relay_hosted.lock_referral_account(uuid),
    relay_hosted.referral_posted_payments(uuid),relay_hosted.referral_level(uuid,numeric),
    relay_hosted.referral_volume(uuid,timestamptz),relay_hosted.referral_claim_open(uuid),
    relay_hosted.claim_customer_referral(text,uuid,bytea,bytea,uuid,integer),relay_hosted.referral_welcome_amount(uuid,bigint)
    FROM PUBLIC;
