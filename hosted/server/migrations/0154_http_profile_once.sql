-- Both output fields describe the same eligible supplier. Without a
-- materialization boundary the planner can expand the selection twice.
CREATE OR REPLACE FUNCTION relay_hosted.text_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH profile AS MATERIALIZED (
        SELECT coalesce(CASE WHEN relay_hosted.text_endpoint_wire((o).base_url)='messages' THEN (
            SELECT f.features FROM relay_hosted.text_offer_supply(o) b
            CROSS JOIN LATERAL (SELECT relay_hosted.native_message_features(b.id,b.base_url) AS features OFFSET 0) f
            ORDER BY cardinality(f.features) DESC NULLS LAST,b.id LIMIT 1
        ) ELSE (
            SELECT s.http_features FROM relay_hosted.text_offer_supply(o) b
            JOIN relay_hosted.local_account_supply a ON (a.item,a.source_id)=(b.id,b.source_id) AND a.configured
            JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id AND s.model=(o).model
            JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=((o).scope_id,s.capacity_key)
                AND m.routes->>(o).model=s.source_id::text
            WHERE (relay_hosted.current_text_supply_policy((o).scope_id,(o).model)).primary_kind IS DISTINCT FROM 'subscription'
            ORDER BY s.source_id LIMIT 1
        ) END,'{}'::text[]) AS features
    )
    SELECT jsonb_build_object('relay_http_features',features,
        'formats',jsonb_build_object('input',CASE WHEN 'images'=ANY(features)
            THEN ARRAY['text','image'] ELSE ARRAY['text'] END,'output',ARRAY['text']))
    FROM profile
$$;
