-- The direct included Ultra grant runs Interactions. It cannot inherit
-- qualification from a Generate Content route or a developer API key.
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
        WHEN 'https://generativelanguage.googleapis.com/v1beta/interactions'
            THEN ARRAY['responses','chat_completions','messages','gemini']
        ELSE ARRAY[]::text[]
    END
$$;
