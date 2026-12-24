-- Keep the pinned transport and the generation selector on the same exact
-- provider paths. No prefix wildcard or extra protocol on a custom host.
CREATE OR REPLACE FUNCTION relay_hosted.text_endpoint_wire(endpoint text) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE substring(endpoint from '/v1(?:beta)?(?:/[^?]*)?$')
        WHEN '/v1' THEN 'responses'
        WHEN '/v1/chat/completions' THEN 'chat_completions'
        WHEN '/v1/messages' THEN 'messages'
        WHEN '/v1beta' THEN 'gemini'
        WHEN '/v1/interactions' THEN 'gemini_interactions'
        WHEN '/v1beta/interactions' THEN 'gemini_interactions'
    END WHERE octet_length(endpoint)<=256 AND (
        endpoint ~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/v1(?:beta)?(?:/[^?]*)?$'
        OR endpoint IN ('https://openrouter.ai/api/v1',
                        'https://openrouter.ai/api/v1/chat/completions',
                        'https://openrouter.ai/api/v1/messages',
                        'https://api.minimax.io/anthropic/v1/messages'))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.generation_addresses(saved text) RETURNS SETOF text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT saved
    UNION ALL
    SELECT saved||suffix FROM unnest(ARRAY['/chat/completions','/messages','/interactions']) suffix
        WHERE right(saved,3)='/v1'
            AND (saved<>'https://openrouter.ai/api/v1' OR suffix<>'/interactions')
    UNION ALL
    SELECT left(saved,-3)||'/v1beta' WHERE right(saved,3)='/v1' AND saved<>'https://openrouter.ai/api/v1'
    UNION ALL
    SELECT saved||'/interactions' WHERE right(saved,7)='/v1beta'
$$;
