-- The local snapshot is already in relay-core's Desktop catalog order. Project
-- that order around saved positions; do not rank model names or versions here.
CREATE OR REPLACE FUNCTION relay_hosted.model_display_inventory(
    iid uuid, scope uuid, saved text[], publishers text[], accounts jsonb
) RETURNS TABLE(model text, publisher text, display_index bigint, local_details jsonb)
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    WITH seen AS (
        SELECT i.model,min(i.checked_at) AS first_seen FROM relay_hosted.text_inventory i
        WHERE i.scope_id=scope GROUP BY i.model
        UNION ALL
        SELECT p.model,p.announced_at FROM relay_hosted.text_publication_plans p
        WHERE p.installation_id=iid AND p.resolution IS NULL
            AND NOT EXISTS (SELECT FROM relay_hosted.text_inventory i WHERE i.scope_id=scope AND i.model=p.model)
    ), paid AS MATERIALIZED (
        SELECT s.model,p.publisher,s.first_seen FROM seen s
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
            (CASE WHEN p.model IS NOT NULL THEN p.publisher ELSE l.details->>'publisher' END) COLLATE "C" AS publisher,
            CASE WHEN l.model IS NOT NULL THEN (l.details - 'publisher' - 'legacy_position')
                || jsonb_build_object('only',p.model IS NULL) END AS local_details,
            p.first_seen,l.local_position,
            CASE WHEN publishers IS NULL THEN (l.details->>'legacy_position')::bigint END AS legacy_position
        FROM paid p FULL JOIN local_models l ON p.model=l.model
    ), ranked AS (
        SELECT c.*,m.ordinal AS model_rank,min(c.first_seen) OVER company AS group_seen,
            min(c.legacy_position) OVER company AS group_legacy,min(c.local_position) OVER company AS group_local,
            coalesce(array_position(publishers,coalesce(c.publisher,''))::bigint,
                CASE WHEN publishers IS NULL THEN min(m.ordinal) OVER company END) AS group_rank,
            -- Insert a new local row before the first saved sibling that
            -- follows it in the catalog. Paid-only IDs have no local position.
            CASE WHEN publishers IS NOT NULL AND c.first_seen IS NULL AND m.ordinal IS NULL THEN
                min(m.ordinal) FILTER (WHERE c.local_position IS NOT NULL) OVER later END AS before_rank,
            -- Before the first unified save the paid and local orders are
            -- independent, even for a paid ID that also has a local binding.
            CASE WHEN publishers IS NULL AND c.first_seen IS NULL AND c.legacy_position IS NULL THEN
                min(c.legacy_position) FILTER (WHERE c.first_seen IS NULL AND m.ordinal IS NULL) OVER later END AS before_legacy
        FROM combined c
        LEFT JOIN unnest(saved) WITH ORDINALITY m(model,ordinal) ON m.model COLLATE "C"=c.model
        WINDOW company AS (PARTITION BY c.publisher),
            later AS (company ORDER BY c.local_position DESC NULLS LAST ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING)
    )
    SELECT r.model,r.publisher,row_number() OVER (
        ORDER BY r.group_rank NULLS LAST,r.group_seen NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_legacy END NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_local END NULLS LAST,r.publisher NULLS LAST,
            coalesce(r.model_rank,r.before_rank) NULLS LAST,r.model_rank IS NOT NULL,
            r.first_seen NULLS LAST,coalesce(r.legacy_position,r.before_legacy) NULLS LAST,
            r.legacy_position IS NOT NULL,r.local_position,r.model
    ),r.local_details
    FROM ranked r
$$;
