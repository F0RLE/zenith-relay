-- A Kimi Device grant and a static plan key may share an address. The
-- existing prepare/record fences also require included, non-plan capacity.
CREATE FUNCTION relay_hosted.conversion_clients(endpoint text) RETURNS text[]
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE
        WHEN endpoint IN ('https://api.anthropic.com/v1/messages',
                          'https://cloudcode-pa.googleapis.com/v1internal:generateContent')
            THEN ARRAY['responses','chat_completions']
        WHEN endpoint='https://api.kimi.ai/coding/v1' THEN ARRAY['messages']
        WHEN endpoint='https://api.kimi.ai/coding/v1/chat/completions' THEN ARRAY['responses']
        ELSE ARRAY[]::text[]
    END
$$;
REVOKE ALL ON FUNCTION relay_hosted.conversion_clients(text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.valid_text_conversion(endpoint text, pair jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT (pair->>'client_wire')=ANY(relay_hosted.conversion_clients(endpoint))
        AND jsonb_typeof(pair)='object'
        AND pair=jsonb_build_object('client_wire',pair->>'client_wire','features',pair->'features')
        AND pair->'features' IN ('[]'::jsonb,'["function_tools"]'::jsonb,
            '["function_tools","tool_choice"]'::jsonb,'["tool_choice","function_tools"]'::jsonb)
$$;

-- Keep the inventory lookup off the hot path for unrelated endpoints.
DO $migration$
DECLARE
    target regprocedure := 'relay_hosted.text_quote_item(relay_hosted.text_supply_binding,integer,bigint,boolean,integer,boolean,boolean,text,uuid,jsonb,bigint)'::regprocedure;
    original text := pg_get_functiondef(target);
    pattern text := $m$IF (binding).base_url IN ('https://api.anthropic.com/v1/messages',
                              'https://cloudcode-pa.googleapis.com/v1internal:generateContent') THEN$m$;
BEGIN
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected quote conversion lookup';
    END IF;
    EXECUTE replace(original,pattern,
        $m$IF cardinality(relay_hosted.conversion_clients((binding).base_url))>0 THEN$m$);
END $migration$;

-- Confirm a complete feature combination on a single route, not the
-- union of the native and converted profiles, or of JSON and SSE probes.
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
            AND ((i.wire_api='messages' AND EXISTS (
                    SELECT FROM relay_hosted.text_offer_supply(o) b
                    WHERE to_jsonb(relay_hosted.native_message_features(b.id,b.base_url)) @> f.features))
                OR (i.wire_api='responses' AND (jsonb_typeof(required_features)='array' OR required_features->'accounts'='true')
                    AND (relay_hosted.native_http_profile(o)->'relay_http_features') @> f.features)
                OR (required_features->'conversion'='true' AND EXISTS(
                    SELECT FROM relay_hosted.converted_http_features(o,required_features->'stream'='true') p
                    WHERE p @> f.features)))
    )
$$;
