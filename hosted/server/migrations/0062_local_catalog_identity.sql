-- A binding adds capacity, not a new model identity. Public readers don't
-- receive the private account snapshot, so retain its display metadata only
-- on already registered local sources. Never create inventory from this data.
ALTER TABLE relay_hosted.local_account_sources
    ADD COLUMN catalog_publisher text,
    ADD COLUMN catalog_position bigint;

CREATE FUNCTION relay_hosted.refresh_local_account_catalog(origin text, models jsonb) RETURNS void
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH catalog AS (
        SELECT m.item->>'model' AS model,m.item->>'publisher' AS publisher,m.ordinality AS pos
        FROM jsonb_array_elements(models) WITH ORDINALITY m(item,ordinality)
        WHERE m.item->>'publisher' IS NULL OR (m.item->>'publisher') COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'
    )
    UPDATE relay_hosted.local_account_sources a
    SET catalog_publisher=m.publisher,catalog_position=m.pos
    FROM relay_hosted.installations h,relay_hosted.service_control c,catalog m
    WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
        AND h.id=a.installation_id AND c.installation_id=h.id AND c.mode='qualification'
        AND a.model=m.model COLLATE "C"
        AND (a.catalog_publisher,a.catalog_position) IS DISTINCT FROM (m.publisher,m.pos)
$$;
REVOKE ALL ON FUNCTION relay_hosted.refresh_local_account_catalog(text,jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.model_display_inventory(
    iid uuid, scope uuid, saved text[], publishers text[], accounts jsonb
) RETURNS TABLE(model text, publisher text, display_index bigint, local_details jsonb)
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    WITH seen AS (
        SELECT i.model,min(i.checked_at) AS first_seen,bool_or(a.source_id IS NOT NULL) AS account,
            min(a.catalog_publisher) AS local_publisher,min(a.catalog_position) AS local_position
        FROM relay_hosted.text_inventory i
        LEFT JOIN relay_hosted.local_account_sources a
            ON (a.installation_id,a.source_id,a.model)=(iid,i.local_source,i.model)
        WHERE i.scope_id=scope GROUP BY i.model
        UNION ALL
        SELECT p.model,p.announced_at,false,NULL,NULL FROM relay_hosted.text_publication_plans p
        WHERE p.installation_id=iid AND p.resolution IS NULL
            AND NOT EXISTS (SELECT FROM relay_hosted.text_inventory i WHERE i.scope_id=scope AND i.model=p.model)
    ), paid AS MATERIALIZED (
        SELECT s.*,p.publisher FROM seen s
        LEFT JOIN relay_hosted.reference_publishers p ON (p.installation_id,p.model)=(iid,s.model)
    ), paid_keys AS (
        SELECT DISTINCT ON (lower(p.model COLLATE "C")) lower(p.model COLLATE "C") AS key,p.model
        FROM paid p ORDER BY lower(p.model COLLATE "C"),p.model
    ), local_models AS (
        SELECT coalesce(p.model,k.model,l.details->>'model') COLLATE "C" AS model,
            l.details,l.ordinality AS local_position
        FROM jsonb_array_elements(accounts->'items') WITH ORDINALITY l(details,ordinality)
        LEFT JOIN paid p ON p.model=(l.details->>'model') COLLATE "C"
        LEFT JOIN paid_keys k ON k.key=lower((l.details->>'model') COLLATE "C")
    ), combined AS (
        SELECT coalesce(p.model,l.model) AS model,
            coalesce(p.publisher,CASE WHEN p.model IS NULL OR p.account
                THEN l.details->>'publisher' END,p.local_publisher) COLLATE "C" AS publisher,
            l.details,p.model IS NULL AS local_only,
            CASE WHEN NOT p.account OR coalesce(l.local_position,p.local_position) IS NULL
                THEN p.first_seen END AS first_seen,
            coalesce(l.local_position,p.local_position) AS local_position,
            CASE WHEN publishers IS NULL THEN (l.details->>'legacy_position')::bigint END AS legacy_position
        FROM paid p FULL JOIN local_models l ON p.model=l.model
    ), positions AS (
        SELECT m.model COLLATE "C" AS model,m.ordinal FROM unnest(saved) WITH ORDINALITY m(model,ordinal)
    ), local_positions AS (
        SELECT lower(m.model) AS key,min(m.ordinal) AS ordinal FROM positions m
        WHERE publishers IS NOT NULL GROUP BY 1
    ), ranked AS (
        SELECT c.*,coalesce(m.ordinal,l.ordinal) AS model_rank,min(c.first_seen) OVER company AS group_seen,
            min(c.legacy_position) OVER company AS group_legacy,min(c.local_position) OVER company AS group_local,
            coalesce(array_position(publishers,coalesce(c.publisher,''))::bigint,
                CASE WHEN publishers IS NULL THEN min(m.ordinal) OVER company END) AS group_rank
        FROM combined c
        LEFT JOIN positions m ON m.model=c.model
        LEFT JOIN local_positions l ON c.first_seen IS NULL AND l.key=lower(c.model COLLATE "C")
        WINDOW company AS (PARTITION BY c.publisher)
    )
    SELECT r.model,r.publisher,row_number() OVER (
        ORDER BY r.group_rank NULLS LAST,r.group_seen NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_legacy END NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_local END NULLS LAST,r.publisher NULLS LAST,
            r.model_rank NULLS LAST,r.first_seen NULLS LAST,r.legacy_position NULLS LAST,r.local_position,r.model
    ),(r.details - 'publisher' - 'legacy_position') || jsonb_build_object(
        'only',r.local_only,
        '_pending',r.first_seen IS NULL AND r.model_rank IS NULL AND r.legacy_position IS NULL,
        '_position',CASE WHEN r.first_seen IS NULL OR (publishers IS NOT NULL AND r.model_rank IS NOT NULL)
            THEN r.local_position END)
    FROM ranked r
$$;
