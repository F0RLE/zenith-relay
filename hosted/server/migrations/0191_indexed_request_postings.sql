-- Posting validation runs once per journal and again for every posting
-- before commit, while the physical slot is still occupied. Match the two
-- existing unique indexes directly instead of scanning unrelated wallets
-- with a nullable workspace join. Keep all deferred checks in place.
CREATE OR REPLACE FUNCTION relay_hosted.request_lines(rid uuid, kind text)
    RETURNS TABLE(seq smallint, account uuid, amount bigint)
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN QUERY
    SELECT e.seq,a.id,e.amount FROM relay_hosted.text_requests r
    LEFT JOIN relay_hosted.text_customer_credits c ON c.request_id=r.id AND kind='request_credit'
    CROSS JOIN LATERAL (VALUES
        (1::smallint,r.workspace_id,'customer_available',CASE kind WHEN 'request_hold' THEN -r.held
            WHEN 'request_close' THEN r.held-r.charged WHEN 'request_credit' THEN c.amount_micro_usd END),
        (2::smallint,r.workspace_id,'customer_reserved',CASE kind WHEN 'request_hold' THEN r.held WHEN 'request_close' THEN -r.held END),
        (3::smallint,NULL::uuid,'inference_revenue',CASE kind WHEN 'request_close' THEN r.charged
            WHEN 'request_credit' THEN -c.amount_micro_usd END)
    ) e(seq,workspace,account_kind,amount)
    CROSS JOIN LATERAL (
        SELECT l.id FROM relay_hosted.ledger_accounts l
        WHERE l.workspace_id=e.workspace AND l.account_kind=e.account_kind
        UNION ALL
        SELECT l.id FROM relay_hosted.ledger_accounts l
        WHERE e.workspace IS NULL AND l.workspace_id IS NULL AND l.account_kind=e.account_kind
    ) a
    WHERE r.id=rid AND e.amount<>0;
END $$;
