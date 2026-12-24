-- A stateless Interactions client may supply a full tool transcript.
-- This does not admit native storage handles or change the physical grant.
CREATE OR REPLACE FUNCTION relay_hosted.conversion_clients(endpoint text) RETURNS text[]
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE endpoint
        WHEN 'https://api.anthropic.com/v1/messages'
            THEN ARRAY['responses','chat_completions','gemini','gemini_interactions']
        WHEN 'https://cloudcode-pa.googleapis.com/v1internal:generateContent'
            THEN ARRAY['responses','chat_completions','messages','gemini_interactions']
        WHEN 'https://api.kimi.ai/coding/v1'
            THEN ARRAY['messages','chat_completions','gemini','gemini_interactions']
        WHEN 'https://api.kimi.ai/coding/v1/chat/completions'
            THEN ARRAY['responses','messages','gemini','gemini_interactions']
        WHEN 'https://generativelanguage.googleapis.com/v1beta/interactions'
            THEN ARRAY['responses','chat_completions','messages','gemini']
        ELSE ARRAY[]::text[]
    END
$$;

DO $migration$
DECLARE
    target regprocedure := 'relay_hosted.key_http_features_allowed(text,uuid,bytea,text,jsonb)'::regprocedure;
    original text := pg_get_functiondef(target);
    pattern text := $m$required_features->>'wire' IN ('messages','responses','chat_completions','gemini')$m$;
BEGIN
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected conversion preflight contract';
    END IF;
    EXECUTE replace(original,pattern,
        $m$required_features->>'wire' IN ('messages','responses','chat_completions','gemini','gemini_interactions')$m$);
END $migration$;
