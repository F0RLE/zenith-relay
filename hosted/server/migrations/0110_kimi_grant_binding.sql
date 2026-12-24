-- A regional OAuth /coding/v1 root is the exact Responses route, not a
-- generic API key authorizing all sibling paths under /v1.
DO $migration$
DECLARE
    target regprocedure := 'relay_hosted.generation_addresses(text)'::regprocedure;
    original text := pg_get_functiondef(target);
    pattern text := $m$right(saved,3)='/v1'$m$;
BEGIN
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 3 THEN
        RAISE EXCEPTION 'unexpected generation address contract: %',target;
    END IF;
    EXECUTE replace(original, pattern, pattern ||
        $m$ AND saved NOT IN ('https://api.kimi.ai/coding/v1','https://api.kimi.com/coding/v1')$m$);
END $migration$;
