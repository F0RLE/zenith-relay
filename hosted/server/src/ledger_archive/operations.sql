-- Read one immutable group at a time. Never serialize whole application rows:
-- the journal has no need for identity, keys, provider payloads or diagnostics.
WITH receipts AS (
    SELECT t.id,t.operation_kind,t.created_at,
        coalesce(t.request_id,t.payment_id,t.refund_id,t.referral_entry_id) AS subject,
        f.payment_id AS refunded_payment,
        CASE WHEN t.request_id IS NOT NULL THEN r.closed_at IS NULL
             WHEN t.refund_id IS NOT NULL THEN f.resolved_at IS NULL
             ELSE false END AS pending,
        (SELECT coalesce(jsonb_agg(jsonb_build_object(
            'sequence',p.sequence,'account',a.id,'kind',a.account_kind,'amount',p.amount_micro_usd
        ) ORDER BY p.sequence),'[]'::jsonb)
         FROM relay_hosted.journal_postings p
         LEFT JOIN relay_hosted.ledger_accounts a ON a.id=p.account_id
            AND (a.workspace_id IS NULL OR a.workspace_id=t.workspace_id)
         WHERE p.transaction_id=t.id) AS lines
    FROM relay_hosted.journal_transactions t
    LEFT JOIN relay_hosted.text_requests r ON r.id=t.request_id AND r.workspace_id=t.workspace_id
    LEFT JOIN relay_hosted.payment_refunds f ON f.id=t.refund_id AND f.workspace_id=t.workspace_id
    WHERE t.workspace_id=$1
)
SELECT pending,jsonb_build_object(
    'id',subject,'refunded_payment',refunded_payment,
    'entries',jsonb_agg(jsonb_build_object(
        'id',id,'kind',operation_kind,'posted_us',(extract(epoch FROM created_at)*1000000)::bigint,
        'lines',lines
    ) ORDER BY CASE operation_kind
        WHEN 'request_hold' THEN 0 WHEN 'refund_hold' THEN 0
        WHEN 'request_credit' THEN 2 ELSE 1 END,id)
)
FROM receipts
GROUP BY subject,refunded_payment,pending ORDER BY subject
