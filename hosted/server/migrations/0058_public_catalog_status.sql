-- A publication outlives its last available supplier. Both public readers
-- use the same publication and rank; only prices require an active listing.
CREATE FUNCTION relay_hosted.public_text_catalog(origin text)
    RETURNS TABLE(model text, publisher text, revision bigint, recorded_at timestamptz,
        offer_id uuid, publication uuid, published_at timestamptz, paused boolean, listed boolean, ordinal bigint)
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH published AS MATERIALIZED (
        SELECT p.model,m.publisher,t.revision,t.recorded_at,r.last_offer,p.publication,p.published_at,
            a.enabled IS FALSE AS paused,l.id IS NOT NULL AS listed,o.input_rate+o.output_rate AS price,
            CASE WHEN cardinality(d.model_order)>0 THEN m.display_index END AS custom_position
        FROM relay_hosted.text_status_publications p
        JOIN relay_hosted.installations h ON h.public_origin=p.public_origin
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,p.scope_id,d.model_order) m
        JOIN relay_hosted.text_model_rules r ON r.id=p.item
        JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        JOIN LATERAL (
            SELECT v.enabled,v.revision,v.recorded_at FROM relay_hosted.text_publication_revisions v
            WHERE (v.installation_id,v.model)=(h.id,p.model) ORDER BY v.revision DESC LIMIT 1
        ) t ON t.enabled
        LEFT JOIN relay_hosted.text_pool_model_access a ON (a.installation_id,a.model)=(h.id,p.model)
        LEFT JOIN relay_hosted.active_text_listings l ON l.id=r.last_offer AND l.public_origin=p.public_origin
        WHERE p.public_origin=$1 AND m.model=p.model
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
REVOKE ALL ON FUNCTION relay_hosted.public_text_catalog(text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.public_text_models(origin text)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'model',c.model,'publisher',c.publisher,'revision',c.revision::text,
        'effective_at_s',floor(extract(epoch FROM c.recorded_at))::bigint,
        'rates',jsonb_build_object('input',o.input_rate::text,'output',o.output_rate::text))
        || CASE WHEN o.context_bands<>'[]' THEN '{"base_only":true}'::jsonb ELSE '{}' END
        ORDER BY c.ordinal),'[]'::jsonb)
    FROM relay_hosted.public_text_catalog($1) c JOIN relay_hosted.text_offers o ON o.id=c.offer_id
    WHERE c.listed
$$;

-- NULL follows the public catalog. An explicit selection can only narrow it.
-- No ready route is a current refusal, not a synthetic monitoring sample.
CREATE OR REPLACE FUNCTION relay_hosted.public_model_status(origin text, allowed_models text[]) RETURNS jsonb
    LANGUAGE sql STABLE CALLED ON NULL INPUT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH latest AS (
        SELECT date_bin(interval '30 minutes',statement_timestamp(),timestamptz 'epoch') AS until
    ), conditions AS MATERIALIZED (
        SELECT c.model,c.ordinal,l.until,s.state AS observed,
            CASE WHEN c.paused THEN 'paused'
                WHEN NOT c.listed OR NOT EXISTS (
                    SELECT FROM relay_hosted.affordable_text_offer_supply(o) b
                    WHERE relay_hosted.text_supplier_binding_ready(b)
                ) THEN 'unavailable'
                ELSE coalesce(s.state,'unknown') END AS state
        FROM relay_hosted.public_text_catalog($1) c JOIN relay_hosted.text_offers o ON o.id=c.offer_id
        CROSS JOIN latest l
        LEFT JOIN relay_hosted.model_status_observations s ON s.publication_id=c.publication
            AND s.slot_at=l.until-interval '30 minutes' AND s.slot_at>=c.published_at
        WHERE $2 IS NULL OR (cardinality($2)<=64 AND c.model=ANY($2))
    )
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'model',c.model,'state',c.state,'observed_until_ms',
        CASE WHEN c.state=c.observed THEN (extract(epoch FROM c.until)*1000)::bigint END)
        ORDER BY array_position($2,c.model),c.ordinal),'[]'))
    FROM conditions c
$$;

-- The public catalog admits up to 128 models. The collector still reads
-- bounded batches, so crossing 64 must not stop observations for all models.
CREATE OR REPLACE FUNCTION relay_hosted.model_monitor_targets(origin text) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH targets AS (
        SELECT publication,model,published_at FROM relay_hosted.text_status_publications
        WHERE public_origin=$1 ORDER BY model LIMIT 129
    )
    SELECT CASE WHEN count(*)>128 THEN '{"error":"status_capacity"}'::jsonb ELSE jsonb_build_object('items',
        coalesce(jsonb_agg(jsonb_build_object('publication_id',publication,'model',model,
            'published_at_ms',ceil(extract(epoch FROM published_at)*1000)::bigint) ORDER BY model),'[]')) END
    FROM targets
$$;
