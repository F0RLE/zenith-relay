-- The display order depends on the installation and scope, not on the
-- publication. Build it once per nonempty scope in this statement's snapshot.
-- Status still includes paused or unavailable publications; only prices filter
-- on listed. Do not cache eligibility, popularity or prices across statements.
CREATE OR REPLACE FUNCTION relay_hosted.public_text_catalog(origin text)
    RETURNS TABLE(model text, publisher text, revision bigint, recorded_at timestamptz,
        offer_id uuid, publication uuid, published_at timestamptz, paused boolean, listed boolean, ordinal bigint)
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH publications AS MATERIALIZED (
        SELECT h.id AS installation_id,p.scope_id,p.model,t.revision,t.recorded_at,r.last_offer,
            p.publication,p.published_at,a.enabled IS FALSE AS paused,l.id IS NOT NULL AS listed,
            o.input_rate+o.output_rate AS price
        FROM relay_hosted.text_status_publications p
        JOIN relay_hosted.installations h ON h.public_origin=p.public_origin
        JOIN relay_hosted.text_model_rules r ON r.id=p.item
        JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        JOIN LATERAL (
            SELECT v.enabled,v.revision,v.recorded_at FROM relay_hosted.text_publication_revisions v
            WHERE (v.installation_id,v.model)=(h.id,p.model) ORDER BY v.revision DESC LIMIT 1
        ) t ON t.enabled
        LEFT JOIN relay_hosted.text_pool_model_access a ON (a.installation_id,a.model)=(h.id,p.model)
        LEFT JOIN relay_hosted.active_text_listings l ON l.id=r.last_offer AND l.public_origin=p.public_origin
        WHERE p.public_origin=$1
    ), layout AS MATERIALIZED (
        SELECT s.installation_id,s.scope_id,m.model,m.publisher,
            CASE WHEN cardinality(d.model_order)>0 THEN m.display_index END AS custom_position
        FROM (SELECT DISTINCT installation_id,scope_id FROM publications) s
        JOIN relay_hosted.model_display_layout d ON d.installation_id=s.installation_id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(s.installation_id,s.scope_id,d.model_order) m
    ), published AS MATERIALIZED (
        SELECT p.*,m.publisher,m.custom_position
        FROM publications p JOIN layout m USING (installation_id,scope_id,model)
    ), recent AS MATERIALIZED (
        SELECT r.offer_id,r.workspace_id,r.execution FROM relay_hosted.text_requests r
        WHERE EXISTS(SELECT FROM published WHERE custom_position IS NULL)
            AND r.started_at>=statement_timestamp()-interval '720 hours' AND r.started_at<statement_timestamp()
        ORDER BY r.started_at DESC,r.id DESC LIMIT 8192
    ), popularity AS (
        SELECT o.model,count(*) AS requests FROM recent r
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id AND o.inventory_id IS NOT NULL
        JOIN published p ON p.model=o.model
        WHERE r.execution='completed' GROUP BY o.model HAVING count(DISTINCT r.workspace_id)>=3
    )
    SELECT p.model,p.publisher,p.revision,p.recorded_at,p.last_offer,p.publication,p.published_at,p.paused,p.listed,
        row_number() OVER (ORDER BY p.custom_position NULLS LAST,u.requests DESC NULLS LAST,
            p.price DESC NULLS LAST,p.model)
    FROM published p LEFT JOIN popularity u ON u.model=p.model
$$;
