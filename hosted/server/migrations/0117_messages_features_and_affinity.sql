-- Do not upgrade earlier checks. A new capability requires a new claimed
-- profile on the same direct supplier as every other requested feature.
ALTER TABLE relay_hosted.text_check_attempts
    DROP CONSTRAINT message_features_valid,
    ADD CONSTRAINT message_features_valid CHECK (
        message_features <@ ARRAY['function_tools','tool_choice','reasoning','images','structured_output']::text[]
        AND (NOT 'tool_choice'=ANY(message_features) OR 'function_tools'=ANY(message_features)));

DO $migration$
DECLARE
    original text;
    marker text;
    replacement text;
BEGIN
    original:=pg_get_functiondef(
        'relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text)'::regprocedure);
    FOR marker,replacement IN SELECT * FROM (VALUES
        ('cardinality(features) NOT BETWEEN 1 AND 3', 'cardinality(features) NOT BETWEEN 1 AND 5'),
        ($m$ARRAY['function_tools','tool_choice','reasoning']::text[]$m$,
         $m$ARRAY['function_tools','tool_choice','reasoning','images','structured_output']::text[]$m$)
    ) changes(pattern,patched) LOOP
        IF array_length(string_to_array(original,marker),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected qualification step: %',marker;
        END IF;
        original:=replace(original,marker,replacement);
    END LOOP;
    EXECUTE original;

    -- Reuse the bounded, key- and authority-scoped cache. The only new
    -- eligible evidence is a settled Messages HTTP generation.
    original:=pg_get_functiondef('relay_hosted.remember_text_route(uuid,uuid,bytea,uuid)'::regprocedure);
    marker:=$m$i.wire_api='responses'$m$;
    IF array_length(string_to_array(original,marker),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected route hint writer';
    END IF;
    EXECUTE replace(original,marker,$m$i.wire_api IN ('responses','messages')$m$);
END $migration$;
