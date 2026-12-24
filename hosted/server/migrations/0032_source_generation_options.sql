CREATE OR REPLACE FUNCTION relay_hosted.source_generation_view(iid uuid, target uuid) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH saved AS MATERIALIZED (
        SELECT w.configuration_revision,w.group_overrides,w.models,w.endpoint,
            s.qualification_scope_ref AS scope,coalesce(v.inventory_epoch,0) AS epoch
        FROM relay_hosted.connection_secret_slots k
        JOIN relay_hosted.service_control s ON s.installation_id=k.installation_id
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,target)
        LEFT JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(iid,target)
            AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
        WHERE (k.installation_id,k.connection_id,k.purpose)=(iid,target,'provider')
            AND k.generation IS NOT NULL AND v.action IS DISTINCT FROM 'trash'
    ), checked AS MATERIALIZED (
        SELECT i.model,x.wire_api FROM saved s
        JOIN relay_hosted.current_text_inventory i ON (i.installation_id,i.source_id,i.scope_id)=(iid,target,s.scope)
        JOIN relay_hosted.text_inventory x ON x.id=i.id
        WHERE relay_hosted.source_copy_route(iid,target,i.base_url,i.uses_proxy)
            AND NOT relay_hosted.text_inventory_revoked(i.id)
    ), configurable AS (
        SELECT p.wire
        FROM saved s
        CROSS JOIN LATERAL (VALUES
            ('responses',right(s.endpoint,3)='/v1'),
            ('messages',right(s.endpoint,12)='/v1/messages' OR right(s.endpoint,3)='/v1'),
            ('gemini',right(s.endpoint,7)='/v1beta' OR right(s.endpoint,3)='/v1')
        ) p(wire,allowed)
        WHERE p.allowed
    ), ids AS MATERIALIZED (
        SELECT m.model COLLATE "C" FROM saved s
        CROSS JOIN LATERAL relay_hosted.member_source_model_ids(iid,target,s.scope,s.epoch,statement_timestamp()) m(model)
    ), models AS (
        SELECT model FROM ids
        UNION
        SELECT m.model COLLATE "C" FROM saved s CROSS JOIN LATERAL unnest(s.models) m(model)
        WHERE NOT EXISTS (SELECT FROM ids)
    ), options AS (
        SELECT m.model,p.publisher,ARRAY(
            SELECT unnest(verified.wires)
            UNION
            -- Configuration does not create qualification, approval or supply.
            SELECT c.wire FROM configurable c
            WHERE c.wire='responses' OR (m.model COLLATE "C" ~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$')
            ORDER BY 1
        ) AS wires,verified.wires AS verified_wires
        FROM models m LEFT JOIN relay_hosted.reference_publishers p
            ON (p.installation_id,p.model)=(iid,lower(m.model COLLATE "C"))
        CROSS JOIN LATERAL (SELECT ARRAY(
            SELECT DISTINCT c.wire_api FROM checked c WHERE c.model=m.model ORDER BY c.wire_api
        ) AS wires) verified
    )
    SELECT jsonb_build_object('source_id',target,'revision',s.configuration_revision::text,
        'group_overrides',coalesce(s.group_overrides,'{}'::jsonb),
        'items',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'model',o.model,'group',o.publisher,'wires',o.wires,'verified_wires',o.verified_wires)
            ORDER BY array_position(l.publisher_order,coalesce(o.publisher,'')) NULLS LAST,
                array_position(l.model_order,o.model) NULLS LAST,o.publisher NULLS LAST,o.model)
            FROM options o LEFT JOIN relay_hosted.model_display_layout l ON l.installation_id=iid),'[]'::jsonb))
    FROM saved s
$$;
