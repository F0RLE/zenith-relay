-- A distinct approval frame, not an exception to ordinary login or refresh.
-- Re-read the same direct, parked slot at begin and at the committing edit.
CREATE FUNCTION relay_hosted.web_copilot_rebind_target(origin text, iid uuid, op uuid, verifier bytea)
    RETURNS TABLE(target uuid, endpoint text, payload_mac bytea, expires_seconds bigint, previous_endpoint text)
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH roots(root) AS (VALUES
        ('https://api.individual.githubcopilot.com'),
        ('https://api.business.githubcopilot.com'),
        ('https://api.enterprise.githubcopilot.com'),
        ('https://api.githubcopilot.com')
    ), routes AS (
        SELECT root, root || suffix AS url, suffix
        FROM roots CROSS JOIN (VALUES (''), ('/chat/completions'), ('/v1/messages')) AS paths(suffix)
    )
    SELECT w.edit_target, w.endpoint, a.payload_mac,
        floor(extract(epoch FROM w.expires_at-clock_timestamp()))::bigint, saved.endpoint
    FROM relay_hosted.web_source_access($1,$2,$3,$4) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=($2,$3)
    JOIN relay_hosted.web_source_intakes saved
        ON (saved.installation_id,saved.source_id,saved.configuration_revision)
           =($2,w.edit_target,w.edit_revision)
    JOIN relay_hosted.source_grant_capacity c
        ON (c.installation_id,c.connection_id)=($2,w.edit_target)
    JOIN routes old ON old.url=saved.endpoint
    JOIN routes proposed ON proposed.url=w.endpoint AND proposed.suffix=old.suffix
    WHERE w.edit_route='keep' AND NOT a.proxied AND NOT saved.proxied
        AND saved.edit_target IS NULL AND saved.committed_at IS NOT NULL
        AND c.included AND NOT c.shared AND c.plan_connector IS NULL
        AND old.root<>proposed.root AND relay_hosted.web_source_route_editable($2,w.edit_target)
$$;
REVOKE ALL ON FUNCTION relay_hosted.web_copilot_rebind_target(text,uuid,uuid,bytea) FROM PUBLIC;
