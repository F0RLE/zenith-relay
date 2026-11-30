CREATE FUNCTION relay_hosted.public_landing_activity(origin text)
RETURNS smallint LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT (
        SELECT (CASE WHEN count(*) >= 60 THEN 3 WHEN count(*) >= 20 THEN 2
            WHEN count(*) >= 5 THEN 1 ELSE 0 END)::smallint
        FROM (
            SELECT 1 FROM relay_hosted.text_requests r
            WHERE r.started_at >= statement_timestamp()-interval '60 seconds'
                AND r.started_at < statement_timestamp()
            ORDER BY r.started_at DESC LIMIT 60
        ) recent
    )
    FROM relay_hosted.closed_installation i
    WHERE i.public_origin = $1 AND NOT i.restore_pending
$$;

REVOKE ALL ON FUNCTION relay_hosted.public_landing_activity(text) FROM PUBLIC;
