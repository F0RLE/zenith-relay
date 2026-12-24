-- An AND inside an OR does not guarantee evaluation order. A Responses
-- preflight must not enumerate every supplier's Messages features first.
-- Check a complete native profile, or a complete opted-in conversion.
CREATE OR REPLACE FUNCTION relay_hosted.key_http_features_allowed(origin text, kid uuid, proof bytea,
    requested text, required_features jsonb) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=CASE
            WHEN jsonb_typeof(required_features)='array' THEN 'responses'
            WHEN required_features->>'wire' IN ('messages','responses','chat_completions') THEN required_features->>'wire' END
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT coalesce(required_features->'features',required_features) AS features) f
        WHERE l.public_origin=origin AND l.model=requested COLLATE "C"
            AND q.workspace_id=relay_hosted.qualified_key_workspace(origin,kid,proof)
            AND relay_hosted.key_allows_model(kid,l.model)
            AND jsonb_typeof(f.features)='array' AND f.features<>'[]'::jsonb
            AND (CASE
                WHEN i.wire_api='messages' THEN EXISTS (
                    SELECT FROM relay_hosted.text_offer_supply(o) b
                    WHERE to_jsonb(relay_hosted.native_message_features(b.id,b.base_url)) @> f.features)
                WHEN i.wire_api='responses' AND (jsonb_typeof(required_features)='array' OR required_features->'accounts'='true')
                    THEN (relay_hosted.native_http_profile(o)->'relay_http_features') @> f.features
                ELSE false END
            OR CASE WHEN required_features->'conversion'='true' THEN EXISTS (
                    SELECT FROM relay_hosted.converted_http_features(o,required_features->'stream'='true') p
                    WHERE p @> f.features)
                ELSE false END)
    )
$$;
