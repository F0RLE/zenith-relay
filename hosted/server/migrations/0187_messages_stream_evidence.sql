-- JSON and SSE must exercise the same native Messages features. A legacy
-- stream check proved text only: do not rewrite its sealed history.
ALTER TABLE relay_hosted.text_check_attempts
    DROP CONSTRAINT message_features_valid,
    ADD CONSTRAINT message_features_valid CHECK (
        message_features <@ ARRAY['function_tools','tool_choice','parallel_tool_calls','reasoning','images','structured_output']::text[]
        AND (NOT 'tool_choice'=ANY(message_features) OR 'function_tools'=ANY(message_features))
        AND (NOT 'parallel_tool_calls'=ANY(message_features) OR 'tool_choice'=ANY(message_features)));

CREATE FUNCTION relay_hosted.native_message_stream_features(item uuid) RETURNS text[]
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT coalesce((
        SELECT probe.message_features FROM relay_hosted.text_stream_checks s
        JOIN relay_hosted.text_check_attempts probe ON probe.id=s.operation_id AND probe.claimed
        JOIN relay_hosted.text_check_attempts original ON original.id=s.inventory_id AND original.claimed
        WHERE s.inventory_id=$1 AND probe.message_features=original.message_features
            AND original.conversion IS NULL AND original.interaction IS NULL
    ),'{}'::text[])
$$;
REVOKE ALL ON FUNCTION relay_hosted.native_message_stream_features(uuid) FROM PUBLIC;

DO $migration$
DECLARE
    attempt regprocedure:='relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text)'::regprocedure;
    stream regprocedure:='relay_hosted.text_stream_check(text,uuid,uuid,uuid,text)'::regprocedure;
    quote_item regprocedure:='relay_hosted.text_quote_item(relay_hosted.text_supply_binding,integer,bigint,boolean,integer,boolean,boolean,text,uuid,jsonb,bigint)'::regprocedure;
    allowed regprocedure:='relay_hosted.key_http_features_allowed(text,uuid,bytea,text,jsonb)'::regprocedure;
    listing regprocedure:='relay_hosted.text_http_profile(relay_hosted.text_offers)'::regprocedure;
    target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          (attempt,'cardinality(features) NOT BETWEEN 1 AND 5','cardinality(features) NOT BETWEEN 1 AND 6'),
          (attempt,$m$OR NOT features <@ ARRAY['function_tools','tool_choice','reasoning','images','structured_output']::text[]$m$,
           $m$OR NOT features <@ ARRAY['function_tools','tool_choice','parallel_tool_calls','reasoning','images','structured_output']::text[]
            OR ('parallel_tool_calls'=ANY(features) AND NOT 'tool_choice'=ANY(features))$m$),
          (stream,'result text; prior uuid;', 'result text; prior uuid; features text[];'),
          (stream,$m$IF step NOT IN ('prepare','claim','record')$m$,
           $m$IF step NOT IN ('prepare','claim','record','claim_messages','record_messages')$m$),
          -- A qualifier from before this migration cannot claim or record the
          -- new profile with a text-only request during a rolling upgrade.
          (stream,$m$IF step='record' THEN$m$,
           $m$features:=coalesce(relay_hosted.native_message_features(i.id,i.base_url),'{}'::text[]);
    IF cardinality(features)>0 THEN
        IF step NOT IN ('prepare','claim_messages','record_messages') THEN RETURN NULL; END IF;
        step:=replace(step,'_messages','');
        profile:=profile||jsonb_build_object('endpoint',i.base_url,'message_features',features);
    ELSIF step IN ('claim_messages','record_messages') THEN RETURN NULL;
    END IF;
    IF step='record' THEN$m$),
          (stream,$m$j.digest=sha256(convert_to(profile::text,'UTF8'))$m$,
           $m$j.message_features=features AND j.digest=sha256(convert_to((profile-'message_features')::text,'UTF8'))$m$),
          (stream,$m$'state','prepared','source',i.source_id$m$,
           $m$'state','prepared','message_features',features,'source',i.source_id$m$),
          (quote_item,$m$relay_hosted.native_message_features((binding).id,(binding).base_url))$m$,
           $m$relay_hosted.native_message_features((binding).id,(binding).base_url),
                'message_stream_features',relay_hosted.native_message_stream_features((binding).id))$m$),
          (allowed,$m$WHERE to_jsonb(relay_hosted.native_message_features(b.id,b.base_url)) @> f.features)$m$,
           $m$WHERE to_jsonb(relay_hosted.native_message_features(b.id,b.base_url)) @> f.features
                        AND (required_features->'stream' IS DISTINCT FROM 'true'::jsonb
                            OR to_jsonb(relay_hosted.native_message_stream_features(b.id)) @> f.features))$m$),
          -- The catalog advertises one combination, not a union of suppliers
          -- or the JSON features of a route with a plain text stream.
          (listing,$m$SELECT profile || CASE WHEN modes IS NULL$m$,
           $m$SELECT profile || CASE WHEN (SELECT wire_api FROM relay_hosted.text_inventory WHERE id=(o).inventory_id)='messages'
        THEN jsonb_build_object('relay_http_stream_features',coalesce((
            SELECT features FROM (
                SELECT to_jsonb(relay_hosted.native_message_stream_features(b.id)) AS features
                FROM relay_hosted.text_offer_supply(o) b WHERE b.base_url='https://api.anthropic.com/v1/messages'
                UNION ALL SELECT f FROM relay_hosted.converted_http_features(o,true) f
            ) qualified ORDER BY jsonb_array_length(features) DESC,features LIMIT 1),'[]'::jsonb))
        ELSE '{}'::jsonb END || CASE WHEN modes IS NULL$m$)
        ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected Messages qualification contract: %, %',target,pattern;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
