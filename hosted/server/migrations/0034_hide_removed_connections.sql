CREATE OR REPLACE FUNCTION relay_hosted.connection_page(iid uuid, after_id uuid, inventory_view text) RETURNS jsonb
    LANGUAGE sql STABLE
    SET search_path TO 'pg_catalog'
    AS $$
    WITH page AS MATERIALIZED (
        SELECT s.connection_id,s.generation IS NOT NULL AS stored FROM relay_hosted.connection_secret_slots s
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,s.connection_id)
        WHERE s.installation_id=iid AND s.purpose='provider' AND (after_id IS NULL OR s.connection_id>after_id)
          AND v.action IS DISTINCT FROM 'remove'
          AND (inventory_view='all' OR (inventory_view='trash')=
            (s.generation IS NOT NULL AND v.action IS NOT DISTINCT FROM 'trash'))
          AND (inventory_view<>'proxies' OR s.generation IS NOT NULL AND EXISTS (
            SELECT FROM relay_hosted.connection_secret_slots p
            WHERE (p.installation_id,p.connection_id,p.purpose)=(iid,s.connection_id,'proxy')
              AND p.generation IS NOT NULL
          ))
        ORDER BY s.connection_id LIMIT 33
    ), visible AS (SELECT * FROM page ORDER BY connection_id LIMIT 32)
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'id',v.connection_id,'label',coalesce(c.plan->>'label',(SELECT i.source_label FROM relay_hosted.text_inventory i
            WHERE i.source_id=v.connection_id ORDER BY i.checked_at DESC,i.id DESC LIMIT 1)),
        'credential_state',CASE WHEN v.stored THEN 'stored' ELSE 'revoked' END,'proxy_bound',p.generation IS NOT NULL,
        'verified_models',ARRAY(SELECT DISTINCT i.model FROM relay_hosted.current_text_inventory i
            WHERE i.installation_id=iid AND i.source_id=v.connection_id ORDER BY i.model)
    ) ORDER BY v.connection_id),'[]'::jsonb),'next_after',CASE WHEN (SELECT count(*) FROM page)=33
        THEN (SELECT connection_id FROM visible ORDER BY connection_id DESC LIMIT 1) END)
    FROM visible v LEFT JOIN relay_hosted.connection_secret_slots p
        ON (p.installation_id,p.connection_id,p.purpose)=(iid,v.connection_id,'proxy')
    LEFT JOIN relay_hosted.desktop_source_copies c
        ON (c.installation_id,c.source_id)=(iid,v.connection_id) AND c.committed_at IS NOT NULL
$$;
