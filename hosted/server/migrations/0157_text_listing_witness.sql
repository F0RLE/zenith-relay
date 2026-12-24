-- A listing needs one eligible source, not a full reservation snapshot.
-- Try the source that published the offer using the same newest-inventory,
-- tariff and fence checks. Its absence says nothing about other suppliers.
CREATE OR REPLACE FUNCTION relay_hosted.listed_text_supply(o relay_hosted.text_offers, check_probe boolean)
    RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT CASE WHEN (relay_hosted.current_text_supply_ref((o).id,false)).snapshot IS NOT NULL
                  OR (relay_hosted.current_text_supply_ref((o).id,true)).snapshot IS NOT NULL THEN true
        WHEN EXISTS(SELECT FROM relay_hosted.text_offer_supply(o,(o).source_id,check_probe)) THEN true
        ELSE EXISTS(SELECT FROM relay_hosted.text_offer_supply(o,NULL,check_probe)) END
$$;
