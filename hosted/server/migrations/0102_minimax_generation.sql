-- A MiniMax /v1 key can speak Chat and Responses. Its native Messages
-- endpoint is in the Anthropic namespace, not /v1/messages. A saved leaf
-- remains single-protocol. Never expand a regional key to a different host.
CREATE OR REPLACE FUNCTION relay_hosted.generation_addresses(saved text) RETURNS SETOF text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH roots AS (
        SELECT saved IN ('https://api.moonshot.ai/v1','https://api.moonshot.cn/v1',
                         'https://api.minimax.io/v1') AS separate_messages,
               saved IN ('https://openrouter.ai/api/v1','https://router.huggingface.co/v1') AS router
    )
    SELECT saved
    UNION ALL
    SELECT saved||suffix FROM roots, unnest(ARRAY['/chat/completions','/messages','/interactions']) suffix
        WHERE right(saved,3)='/v1'
            AND (NOT router OR suffix<>'/interactions')
            AND (NOT separate_messages OR suffix='/chat/completions')
    UNION ALL
    SELECT left(saved,-3)||'/anthropic/v1/messages' FROM roots WHERE separate_messages
    UNION ALL
    SELECT left(saved,-3)||'/v1beta' FROM roots
        WHERE right(saved,3)='/v1' AND NOT router AND NOT separate_messages
    UNION ALL
    SELECT saved||'/interactions' WHERE right(saved,7)='/v1beta'
$$;
