-- Each cell still requires its own direct grant, JSON and streaming checks.
-- A native wire is never a conversion; Interactions is a separate contract.
CREATE OR REPLACE FUNCTION relay_hosted.conversion_clients(endpoint text) RETURNS text[]
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE endpoint
        WHEN 'https://api.anthropic.com/v1/messages'
            THEN ARRAY['responses','chat_completions','gemini']
        WHEN 'https://cloudcode-pa.googleapis.com/v1internal:generateContent'
            THEN ARRAY['responses','chat_completions','messages']
        WHEN 'https://api.kimi.ai/coding/v1'
            THEN ARRAY['messages','chat_completions','gemini']
        WHEN 'https://api.kimi.ai/coding/v1/chat/completions'
            THEN ARRAY['responses','messages','gemini']
        ELSE ARRAY[]::text[]
    END
$$;

-- Extend the conversion preflight without adding native Gemini features
-- or changing the lazy, per-wire supplier lookup.
DO $migration$
DECLARE
    target regprocedure := 'relay_hosted.key_http_features_allowed(text,uuid,bytea,text,jsonb)'::regprocedure;
    original text := pg_get_functiondef(target);
    pattern text := $m$required_features->>'wire' IN ('messages','responses','chat_completions')$m$;
BEGIN
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected conversion preflight contract';
    END IF;
    EXECUTE replace(original,pattern,
        $m$required_features->>'wire' IN ('messages','responses','chat_completions','gemini')$m$);
END $migration$;
