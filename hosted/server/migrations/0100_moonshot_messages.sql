-- Both regional API origins use a separate Anthropic namespace. Never
-- substitute a Kimi Code subscription endpoint or switch regions.
CREATE OR REPLACE FUNCTION relay_hosted.text_endpoint_wire(endpoint text) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE
        WHEN endpoint ~ '^https://[a-z0-9.-]+/v1/projects/[a-z][a-z0-9-]{4,28}[a-z0-9]/locations/[a-z][a-z0-9-]{0,29}/publishers/google$'
            AND split_part(endpoint,'/',3) = CASE split_part(endpoint,'/',8)
                WHEN 'global' THEN 'aiplatform.googleapis.com'
                WHEN 'us' THEN 'aiplatform.us.rep.googleapis.com'
                WHEN 'eu' THEN 'aiplatform.eu.rep.googleapis.com'
                ELSE CASE WHEN split_part(endpoint,'/',8) ~ '^[a-z][a-z0-9-]*-[a-z0-9-]*[0-9]$'
                    THEN split_part(endpoint,'/',8)||'-aiplatform.googleapis.com' END
                END THEN 'gemini'
        WHEN endpoint ~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/v1(?:beta)?(?:/[^?]*)?$'
            OR endpoint IN ('https://openrouter.ai/api/v1',
                            'https://openrouter.ai/api/v1/chat/completions',
                            'https://openrouter.ai/api/v1/messages',
                            'https://api.minimax.io/anthropic/v1/messages',
                            'https://api.moonshot.ai/anthropic/v1/messages',
                            'https://api.moonshot.cn/anthropic/v1/messages')
        THEN CASE substring(endpoint from '/v1(?:beta)?(?:/[^?]*)?$')
            WHEN '/v1' THEN 'responses'
            WHEN '/v1/chat/completions' THEN 'chat_completions'
            WHEN '/v1/messages' THEN 'messages'
            WHEN '/v1beta' THEN 'gemini'
            WHEN '/v1/interactions' THEN 'gemini_interactions'
            WHEN '/v1beta/interactions' THEN 'gemini_interactions'
        END
    END WHERE octet_length(endpoint)<=256
$$;

CREATE OR REPLACE FUNCTION relay_hosted.generation_addresses(saved text) RETURNS SETOF text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH roots AS (
        SELECT saved IN ('https://api.moonshot.ai/v1','https://api.moonshot.cn/v1') AS moonshot,
               saved='https://openrouter.ai/api/v1' AS openrouter
    )
    SELECT saved
    UNION ALL
    SELECT saved||suffix FROM roots, unnest(ARRAY['/chat/completions','/messages','/interactions']) suffix
        WHERE right(saved,3)='/v1'
            AND (NOT openrouter OR suffix<>'/interactions')
            AND (NOT moonshot OR suffix='/chat/completions')
    UNION ALL
    SELECT left(saved,-3)||'/anthropic/v1/messages' FROM roots WHERE moonshot
    UNION ALL
    SELECT left(saved,-3)||'/v1beta' FROM roots
        WHERE right(saved,3)='/v1' AND NOT openrouter AND NOT moonshot
    UNION ALL
    SELECT saved||'/interactions' WHERE right(saved,7)='/v1beta'
$$;
