CREATE FUNCTION relay_hosted.init_customer_referral_code() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    INSERT INTO relay_hosted.customer_referral_codes(workspace_id) VALUES(NEW.id);
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.init_customer_referral_code() FROM PUBLIC;

CREATE TRIGGER personal_referral_code AFTER INSERT ON relay_hosted.workspaces
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.init_customer_referral_code();

INSERT INTO relay_hosted.customer_referral_codes(workspace_id)
    SELECT id FROM relay_hosted.workspaces ON CONFLICT (workspace_id) DO NOTHING;

CREATE OR REPLACE FUNCTION relay_hosted.read_customer_referrals(origin text, provider uuid, binding bytea, token bytea, rate integer) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; codes relay_hosted.customer_referral_codes; a relay_hosted.customer_referrals;
    totals record; bps integer; stamp timestamptz:=statement_timestamp(); threshold bigint;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF rate>0 THEN
        SELECT * INTO STRICT codes FROM relay_hosted.customer_referral_codes WHERE workspace_id=ss.workspace_id;
    END IF;
    SELECT * INTO totals FROM relay_hosted.referral_totals(ss.workspace_id,stamp);
    bps:=relay_hosted.referral_level(ss.workspace_id,totals.volume);
    threshold:=CASE bps WHEN 500 THEN 500000000 WHEN 700 THEN 2000000000 END;
    SELECT * INTO a FROM relay_hosted.customer_referrals WHERE invited_workspace_id=ss.workspace_id AND welcome_bps>0;
    RETURN jsonb_build_object(
        'code',codes.code,'reward_bps',CASE WHEN codes.code IS NOT NULL THEN bps ELSE 0 END,
        'promo',CASE WHEN bps=1000 AND codes.promo_bps IS NOT NULL
            THEN jsonb_build_object('code',codes.promo_code,'bonus_bps',codes.promo_bps) END,
        'invited',(SELECT count(*) FROM relay_hosted.customer_referrals x WHERE x.inviter_workspace_id=ss.workspace_id),
        'funded',totals.funded,'earned_micro_usd',totals.earned::text,'volume_micro_usd',totals.volume::text,
        'next_threshold_micro_usd',threshold::text,
        'pending_micro_usd',totals.pending::text,'available_micro_usd',greatest(0,totals.mature-totals.spent-totals.reserved)::text,
        'reserved_micro_usd',totals.reserved::text,'paid_micro_usd',totals.paid_out::text,
        'offset_due_micro_usd',greatest(0,totals.spent-totals.mature)::text,
        'next_release_at_s',floor(extract(epoch FROM totals.next_release))::bigint,
        'can_redeem',relay_hosted.customer_effects_open(ss.scope_id),
        'welcome',CASE WHEN a.invited_workspace_id IS NOT NULL THEN jsonb_build_object('bonus_bps',a.welcome_bps,
            'used',EXISTS (SELECT FROM relay_hosted.referral_payments p WHERE p.invited_workspace_id=ss.workspace_id AND p.welcome_bps>0)) END,
        'next_payout_at_s',floor(extract(epoch FROM relay_hosted.next_referral_payout(stamp)))::bigint,
        'payout_methods',(SELECT coalesce(jsonb_agg(jsonb_build_object('code',m.code,'fee_micro_usd',m.fee_micro_usd::text)
            ORDER BY m.code),'[]') FROM relay_hosted.referral_payout_methods m JOIN relay_hosted.referral_payout_destinations d
            ON d.method=m.code AND d.workspace_id=ss.workspace_id WHERE m.enabled),
        'payouts',(SELECT coalesce(jsonb_agg(relay_hosted.referral_payout_summary(p) ORDER BY p.requested_at DESC,p.id DESC),'[]')
            FROM (SELECT * FROM relay_hosted.referral_payouts x WHERE x.workspace_id=ss.workspace_id
                ORDER BY (x.state IN ('requested','processing')) DESC,x.requested_at DESC,x.id DESC LIMIT 8) p));
END $$;
