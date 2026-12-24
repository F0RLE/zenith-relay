-- Extended turns must not materialize all prices, cache and socket profiles
-- for the workspace. This is the same key/model scope as key_text_catalog.
CREATE FUNCTION relay_hosted.key_http_features_allowed(origin text, kid uuid, proof bytea,
    requested text, required_features jsonb) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
    AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api='responses'
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        WHERE l.public_origin=origin AND l.model=requested COLLATE "C"
            AND q.workspace_id=relay_hosted.qualified_key_workspace(origin,kid,proof)
            AND relay_hosted.key_allows_model(kid,l.model)
            AND jsonb_typeof(required_features)='array' AND required_features<>'[]'::jsonb
            AND (relay_hosted.text_http_profile(o)->'relay_http_features') @> required_features
    )
$$;
REVOKE ALL ON FUNCTION relay_hosted.key_http_features_allowed(text,uuid,bytea,text,jsonb) FROM PUBLIC;
