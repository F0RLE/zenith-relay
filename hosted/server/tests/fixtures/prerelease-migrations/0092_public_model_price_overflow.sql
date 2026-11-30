CREATE FUNCTION relay_hosted.public_text_models(origin text, probe_more boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH listed AS MATERIALIZED (
        SELECT l.model,l.input_rate,l.output_rate,p.revision,p.recorded_at
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.installations h ON h.public_origin=l.public_origin
        JOIN relay_hosted.service_control s ON s.installation_id=h.id AND s.restore_operation IS NULL
        CROSS JOIN LATERAL (
            SELECT r.enabled,r.revision,r.recorded_at FROM relay_hosted.text_publication_revisions r
            WHERE (r.installation_id,r.model)=(h.id,l.model)
            ORDER BY r.revision DESC LIMIT 1
        ) p
        WHERE l.public_origin=$1 AND p.enabled
    ), recent AS MATERIALIZED (
        -- Bound the usage scan; only the resulting model order is returned.
        SELECT r.offer_id,r.workspace_id,r.execution FROM relay_hosted.text_requests r
        WHERE EXISTS(SELECT FROM listed) AND r.started_at>=statement_timestamp()-interval '720 hours'
            AND r.started_at<statement_timestamp()
        ORDER BY r.started_at DESC,r.id DESC LIMIT 8192
    ), popularity AS (
        SELECT o.model,count(*) AS requests FROM recent r
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id AND o.inventory_id IS NOT NULL
        JOIN listed l ON l.model=o.model
        WHERE r.execution='completed'
        GROUP BY o.model HAVING count(DISTINCT r.workspace_id)>=3
    ), ranked AS (
        SELECT l.*,coalesce(p.requests,0) AS requests,l.input_rate+l.output_rate AS price
        FROM listed l LEFT JOIN popularity p USING(model)
        ORDER BY requests DESC,price DESC,l.model LIMIT (CASE WHEN $2 THEN 5 ELSE 4 END)
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'model',model,'revision',revision::text,'effective_at_s',floor(extract(epoch FROM recorded_at))::bigint,
        'rates',jsonb_build_object('input',input_rate::text,'output',output_rate::text))
        ORDER BY requests DESC,price DESC,model),'[]'::jsonb)
    FROM ranked
$$;
REVOKE ALL ON FUNCTION relay_hosted.public_text_models(text, boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.public_text_models(origin text)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT relay_hosted.public_text_models($1, false)
$$;
