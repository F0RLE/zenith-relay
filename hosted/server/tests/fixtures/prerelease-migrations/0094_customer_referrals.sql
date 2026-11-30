CREATE TABLE relay_hosted.customer_referral_codes (
    workspace_id uuid PRIMARY KEY REFERENCES relay_hosted.workspaces,
    code uuid NOT NULL UNIQUE DEFAULT gen_random_uuid()
);

CREATE TABLE relay_hosted.customer_referrals (
    invited_workspace_id uuid PRIMARY KEY REFERENCES relay_hosted.workspaces,
    inviter_workspace_id uuid NOT NULL REFERENCES relay_hosted.customer_referral_codes(workspace_id),
    reward_bps integer NOT NULL CHECK (reward_bps BETWEEN 1 AND 10000),
    attributed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (invited_workspace_id<>inviter_workspace_id)
);
CREATE INDEX customer_referrals_inviter ON relay_hosted.customer_referrals(inviter_workspace_id);

CREATE FUNCTION relay_hosted.attribute_customer_referral(space uuid, invite uuid, rate integer)
RETURNS void LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    INSERT INTO relay_hosted.customer_referrals(invited_workspace_id,inviter_workspace_id,reward_bps)
    SELECT space,c.workspace_id,rate FROM relay_hosted.customer_referral_codes c
    JOIN relay_hosted.workspaces w ON w.id=c.workspace_id
    JOIN relay_hosted.users u ON u.id=w.owner_user_id
    WHERE c.code=invite AND c.workspace_id<>space AND rate BETWEEN 1 AND 10000
        AND u.disabled_at IS NULL
    ON CONFLICT (invited_workspace_id) DO NOTHING
$$;

CREATE FUNCTION relay_hosted.read_customer_referrals(origin text, provider uuid, binding bytea, token bytea, rate integer)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; invite uuid; result jsonb;
BEGIN
    -- Insert the opaque share code once, including under simultaneous first reads.
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF rate BETWEEN 1 AND 10000 THEN
        INSERT INTO relay_hosted.customer_referral_codes(workspace_id) VALUES(ss.workspace_id)
            ON CONFLICT (workspace_id) DO NOTHING;
        SELECT code INTO STRICT invite FROM relay_hosted.customer_referral_codes WHERE workspace_id=ss.workspace_id;
    END IF;
    WITH invited AS (
        SELECT * FROM relay_hosted.customer_referrals WHERE inviter_workspace_id=ss.workspace_id
    ), credited AS (
        SELECT a.invited_workspace_id,a.reward_bps,
            greatest(0,i.credit_micro_usd-coalesce(r.refunded,0)) AS net
        FROM invited a
        JOIN relay_hosted.journal_transactions j ON j.workspace_id=a.invited_workspace_id
            AND j.operation_kind='payment_credit' AND j.created_at>=a.attributed_at
        JOIN relay_hosted.payment_intents i ON i.id=j.payment_id AND i.workspace_id=j.workspace_id
        JOIN relay_hosted.merchant_bindings m ON m.id=i.merchant_binding_id AND m.environment='live'
        LEFT JOIN LATERAL (
            SELECT sum(f.amount_micro_usd) AS refunded
            FROM relay_hosted.payment_refunds f JOIN relay_hosted.journal_transactions rf ON rf.refund_id=f.id
                AND rf.operation_kind='refund_paid'
            WHERE f.payment_id=i.id
        ) r ON true
    )
    SELECT jsonb_build_object('code',invite,'reward_bps',CASE WHEN invite IS NOT NULL THEN rate ELSE 0 END,
        'invited',(SELECT count(*) FROM invited),
        'funded',count(DISTINCT invited_workspace_id) FILTER (WHERE net>0),
        'earned_micro_usd',coalesce(sum(trunc(net*reward_bps/10000)),0)::text)
    INTO result FROM credited;
    RETURN result;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.attribute_customer_referral(uuid,uuid,integer),
    relay_hosted.read_customer_referrals(text,uuid,bytea,bytea,integer) FROM PUBLIC;
