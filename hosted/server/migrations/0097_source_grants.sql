-- A service account cannot select an arbitrary issuer, project path or host.
-- Keep the existing exact API and compatibility mappings unchanged.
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
                            'https://api.minimax.io/anthropic/v1/messages')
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

-- Conditional on a live owner approval. The vault can re-read the same
-- permission but cannot create or extend it. Edits retain the original route.
CREATE FUNCTION relay_hosted.web_grant_target(origin text, iid uuid, op uuid, verifier bytea)
    RETURNS TABLE(target uuid, endpoint text, payload_mac bytea, expires_seconds bigint)
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(w.edit_target,a.source_id),w.endpoint,a.payload_mac,
        floor(extract(epoch FROM w.expires_at-clock_timestamp()))::bigint
    FROM relay_hosted.web_source_access($1,$2,$3,$4) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=($2,$3)
    WHERE NOT a.proxied AND (w.edit_target IS NULL OR (
        w.edit_route='keep' AND EXISTS (
            SELECT FROM relay_hosted.web_source_intakes saved
            WHERE (saved.installation_id,saved.source_id,saved.configuration_revision)
                =($2,w.edit_target,w.edit_revision)
                AND saved.endpoint=w.endpoint AND NOT saved.proxied
                AND saved.edit_target IS NULL AND saved.committed_at IS NOT NULL)))
        AND (w.endpoint='https://router.huggingface.co/v1/chat/completions'
            OR (right(w.endpoint,18)='/publishers/google'
                AND relay_hosted.text_endpoint_wire(w.endpoint)='gemini'))
$$;

REVOKE ALL ON FUNCTION relay_hosted.web_grant_target(text,uuid,uuid,bytea) FROM PUBLIC;
