-- Only in the disposable cluster. Statement text stays inside PostgreSQL;
-- neither arbitrary identifiers nor literal values are labels.
CREATE FUNCTION metrics.phase(actor name, command text) RETURNS text
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE actor
        WHEN 'route_worker' THEN 'worker.'
        WHEN 'route_vault' THEN 'vault.'
        WHEN 'report_reader' THEN 'report.'
    END || CASE
        WHEN command IS NULL THEN 'inactive'
        WHEN strpos(command,'relay_hosted.qualified_key_workspace(')>0 THEN 'access'
        WHEN strpos(command,'relay_hosted.reserve_published_text(')>0 THEN 'reserve'
        WHEN strpos(command,'relay_hosted.request_text_candidates(')>0 THEN 'quote'
        WHEN strpos(command,'relay_hosted.claim_text_candidate(')>0
          OR strpos(command,'relay_hosted.claim_proxied_text_candidate(')>0 THEN 'claim'
        WHEN strpos(command,'relay_hosted.source_copy_route(')>0 THEN 'route'
        WHEN strpos(command,'relay_hosted.capture_text_terminal(')>0 THEN 'capture'
        WHEN strpos(command,'relay_hosted.reconcile_text_attempt(')>0 THEN 'settle'
        WHEN strpos(command,'relay_hosted.executor_pulse(')>0 THEN 'pulse'
        WHEN strpos(command,'relay_hosted.record_request_diagnostic(')>0 THEN 'diagnostic'
        WHEN strpos(command,'relay_hosted.key_text_status(')>0 THEN 'status'
        WHEN strpos(command,'relay_hosted.start_usage_report(')>0 THEN 'open'
        WHEN strpos(command,'relay_hosted.customer_usage_export(')>0 THEN 'export'
        WHEN strpos(command,'relay_hosted.change_source_serving(')>0 THEN 'change'
        WHEN strpos(command,'pg_advisory_xact_lock_shared(')>0 THEN 'shared_lock'
        WHEN command LIKE 'LISTEN %' THEN 'listen'
        WHEN command='BEGIN' THEN 'begin'
        WHEN command='COMMIT' THEN 'commit'
        ELSE 'other'
    END
$$;

CREATE VIEW metrics.phase_totals AS
    SELECT metrics.phase(p.rolname,s.query) AS phase,
           sum(s.calls)::bigint AS calls, sum(s.total_exec_time) AS ms,
           sum(s.shared_blks_hit)::bigint AS hits, sum(s.shared_blks_read)::bigint AS reads
    FROM metrics.pg_stat_statements(true) s JOIN pg_roles p ON p.oid=s.userid
    WHERE s.toplevel AND p.rolname IN ('route_worker','route_vault','report_reader')
    GROUP BY 1;
