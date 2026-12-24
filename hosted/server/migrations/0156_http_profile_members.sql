-- An ordinary Responses selection already names exactly the items that
-- text_offer_supply would return. Reuse only the IDs, never the features:
-- read those from one current account route, not from a union of accounts.
-- A stream-only set cannot describe every eligible HTTP supplier.
CREATE OR REPLACE FUNCTION relay_hosted.text_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH profile AS MATERIALIZED (
        SELECT coalesce(CASE WHEN relay_hosted.text_endpoint_wire((o).base_url)='messages' THEN (
            SELECT f.features FROM relay_hosted.text_offer_supply(o) b
            CROSS JOIN LATERAL (SELECT relay_hosted.native_message_features(b.id,b.base_url) AS features OFFSET 0) f
            ORDER BY cardinality(f.features) DESC NULLS LAST,b.id LIMIT 1
        ) ELSE (
            SELECT s.http_features FROM unnest(coalesce((
                SELECT x.items FROM relay_hosted.current_text_supply_ref((o).id,false) c
                JOIN relay_hosted.text_supply_sets x ON (x.id,x.scope_id)=(c.snapshot,(o).scope_id)
                JOIN relay_hosted.text_inventory anchor ON anchor.id=(o).inventory_id
                WHERE anchor.wire_api='responses'
            ),ARRAY(SELECT b.id FROM relay_hosted.text_offer_supply(o) b))) eligible(item)
            JOIN relay_hosted.text_inventory i ON i.id=eligible.item
            JOIN relay_hosted.local_account_supply a ON (a.item,a.source_id)=(i.id,i.source_id) AND a.configured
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
