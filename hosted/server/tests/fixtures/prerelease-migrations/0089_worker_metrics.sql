CREATE INDEX text_open_close_deadline ON relay_hosted.text_requests(close_by)
    WHERE closed_at IS NULL;
CREATE INDEX text_open_claim_deadline ON relay_hosted.text_requests(claim_by)
    WHERE closed_at IS NULL AND execution='reserved';

CREATE FUNCTION relay_hosted.monitor_cleanup_jobs()
RETURNS TABLE(task text,state text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT c.job,c.state FROM relay_hosted.operation_conditions(statement_timestamp()) c
    WHERE c.job IN ('usage_report_cleanup','service_notice_cleanup','checkout_quote_cleanup',
        'checkout_resume_cleanup','request_diagnostic_cleanup')
    ORDER BY c.job
$$;

-- A successful pass can leave work behind. Probe the actionable deadlines and
-- durable evidence independently; each lookup can stop at the first match.
CREATE FUNCTION relay_hosted.monitor_text_settlement()
RETURNS TABLE(worker_state text,overdue_hold boolean,unapplied_terminal boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH snapshot AS (
        SELECT statement_timestamp() AS stamp,statement_timestamp()-interval '20 seconds' AS cutoff
    )
    SELECT (SELECT c.state FROM relay_hosted.operation_conditions(s.stamp) c WHERE c.job='request_reconciliation'),
        EXISTS (SELECT FROM relay_hosted.text_requests r WHERE r.closed_at IS NULL AND r.close_by<=s.cutoff)
        OR EXISTS (SELECT FROM relay_hosted.text_requests r
            WHERE r.closed_at IS NULL AND r.execution='reserved' AND r.claim_by<=s.cutoff),
        EXISTS (SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.applied_at IS NULL AND e.observed_at<=s.cutoff)
    FROM snapshot s
$$;

REVOKE ALL ON FUNCTION relay_hosted.monitor_cleanup_jobs(),relay_hosted.monitor_text_settlement() FROM PUBLIC;
