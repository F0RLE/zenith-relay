-- A rotating credential and an included subscription are different facts.
-- Read both from the same unique vault binding. Do not disclose its owner
-- or materialize any quota windows in the per-request quote.
DO $migration$
DECLARE
    target regprocedure:='relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)'::regprocedure;
    original text:=pg_get_functiondef(target);
    projection text:=$m$'source_grant',i.base_url LIKE 'https://%' AND EXISTS(
                SELECT FROM relay_hosted.source_grant_capacity g
                WHERE (g.installation_id,g.connection_id)=(control.installation_id,i.source_id)),$m$;
    binding text:='LEFT JOIN relay_hosted.local_account_supply l ON';
BEGIN
    IF array_length(string_to_array(original,projection),1) IS DISTINCT FROM 2
        OR array_length(string_to_array(original,binding),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected text supplier quote';
    END IF;
    original:=replace(original,projection,$m$'source_grant',i.base_url LIKE 'https://%' AND g.connection_id IS NOT NULL,
            'included_grant',coalesce(g.included,false),$m$);
    EXECUTE replace(original,binding,$m$LEFT JOIN relay_hosted.source_grant_capacity g
            ON (g.installation_id,g.connection_id)=(control.installation_id,i.source_id)
        LEFT JOIN relay_hosted.local_account_supply l ON$m$);
END $migration$;
