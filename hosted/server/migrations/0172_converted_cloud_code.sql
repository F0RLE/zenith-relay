-- The endpoint fixes the supplier wire. Never infer a Gemini grant from
-- a client model name or accept a generic Generate Content API key.
CREATE OR REPLACE FUNCTION relay_hosted.valid_text_conversion(endpoint text, pair jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT endpoint IN ('https://api.anthropic.com/v1/messages',
                         'https://cloudcode-pa.googleapis.com/v1internal:generateContent')
        AND jsonb_typeof(pair)='object'
        AND pair->>'client_wire' IN ('responses','chat_completions')
        AND pair=jsonb_build_object('client_wire',pair->>'client_wire','features',pair->'features')
        AND pair->'features' IN ('[]'::jsonb,'["function_tools"]'::jsonb,
            '["function_tools","tool_choice"]'::jsonb,'["tool_choice","function_tools"]'::jsonb)
$$;

-- Use the same allowlist when recording evidence as when claiming the probe.
-- Keep all existing authority, epoch, grant and digest checks intact.
DO $migration$
DECLARE
    target regprocedure := 'relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet,inet)'::regprocedure;
    original text := pg_get_functiondef(target);
    pattern text := $m$IF wire<>'messages' OR proxied OR NOT EXISTS($m$;
BEGIN
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected text conversion recording contract';
    END IF;
    EXECUTE replace(original,pattern,
        $m$IF relay_hosted.valid_text_conversion(endpoint,pair) IS NOT TRUE OR proxied OR NOT EXISTS($m$);
END $migration$;

CREATE OR REPLACE FUNCTION relay_hosted.text_quote_item(
    binding relay_hosted.text_supply_binding, input_bytes integer, cost bigint,
    busy boolean, priority integer, has_grant boolean, included boolean,
    connector text, physical uuid, policy jsonb, occupied bigint)
    RETURNS jsonb LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog'
AS $$
DECLARE quote jsonb; pair jsonb;
BEGIN
    quote:=jsonb_build_object(
        'item',(binding).id,'source',(binding).source_id,'model',(binding).model,
        'endpoint',(binding).base_url,
        'source_grant',(binding).base_url LIKE 'https://%' AND has_grant,
        'included_grant',coalesce(included,false),'plan_connector',connector,
        'provider_revision',(binding).provider_revision,'proxy_revision',(binding).proxy_revision,
        'uses_proxy',(binding).uses_proxy,'direct_ipv4',host((binding).direct_ipv4),
        'input_bytes',input_bytes,'rate_revision',(binding).rate_revision,
        'cost',cost,'busy',busy,'priority',priority);
    IF (binding).base_url IN ('https://api.anthropic.com/v1/messages',
                              'https://cloudcode-pa.googleapis.com/v1internal:generateContent') THEN
        SELECT j.conversion INTO pair FROM relay_hosted.text_check_attempts j
            WHERE j.id=(binding).id AND j.claimed AND j.conversion IS NOT NULL;
        IF pair IS NOT NULL THEN
            quote:=quote || jsonb_build_object('conversion',pair);
        ELSIF (binding).base_url='https://api.anthropic.com/v1/messages' THEN
            quote:=quote || jsonb_build_object('message_features',
                relay_hosted.native_message_features((binding).id,(binding).base_url));
        END IF;
    END IF;
    IF physical IS NOT NULL THEN
        quote:=quote || jsonb_build_object('account',
            policy||jsonb_build_object('physical',physical,'occupied',occupied));
    END IF;
    RETURN quote;
END $$;
