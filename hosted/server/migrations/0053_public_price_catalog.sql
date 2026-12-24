-- Return one ordered snapshot. Page size and company selection belong to the UI.
CREATE OR REPLACE FUNCTION relay_hosted.public_text_models(origin text)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH listed AS MATERIALIZED (
        SELECT l.model,m.publisher,l.input_rate,l.output_rate,p.revision,p.recorded_at,
            o.context_bands<>'[]' AS base_only,
            CASE WHEN cardinality(d.model_order)>0 THEN m.display_index END AS custom_position
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.installations h ON h.public_origin=l.public_origin
        JOIN relay_hosted.service_control s ON s.installation_id=h.id AND s.restore_operation IS NULL
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        CROSS JOIN LATERAL (
            SELECT r.enabled,r.revision,r.recorded_at FROM relay_hosted.text_publication_revisions r
            WHERE (r.installation_id,r.model)=(h.id,l.model)
            ORDER BY r.revision DESC LIMIT 1
        ) p
        WHERE l.public_origin=$1 AND p.enabled AND m.model=l.model
    ), recent AS MATERIALIZED (
        SELECT r.offer_id,r.workspace_id,r.execution FROM relay_hosted.text_requests r
        WHERE EXISTS(SELECT FROM listed WHERE custom_position IS NULL)
            AND r.started_at>=statement_timestamp()-interval '720 hours' AND r.started_at<statement_timestamp()
        ORDER BY r.started_at DESC,r.id DESC LIMIT 8192
    ), popularity AS (
        SELECT o.model,count(*) AS requests FROM recent r
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id AND o.inventory_id IS NOT NULL
        JOIN listed l ON l.model=o.model
        WHERE r.execution='completed' GROUP BY o.model HAVING count(DISTINCT r.workspace_id)>=3
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'model',l.model,'publisher',l.publisher,'revision',l.revision::text,
        'effective_at_s',floor(extract(epoch FROM l.recorded_at))::bigint,
        'rates',jsonb_build_object('input',l.input_rate::text,'output',l.output_rate::text))
        || CASE WHEN l.base_only THEN '{"base_only":true}'::jsonb ELSE '{}' END
        ORDER BY l.custom_position NULLS LAST,p.requests DESC NULLS LAST,l.input_rate+l.output_rate DESC,l.model),'[]'::jsonb)
    FROM listed l LEFT JOIN popularity p USING(model)
$$;

DROP FUNCTION relay_hosted.public_text_models(text, boolean);
