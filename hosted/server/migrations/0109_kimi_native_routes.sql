-- A root represents Responses in the Hosted inventory. Keep every regional
-- destination grant-only; choosing Messages must not admit a static key.
DO $migration$
DECLARE
    target regprocedure;
    pattern text;
    replacement text;
    original text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          ('relay_hosted.text_endpoint_wire(text)'::regprocedure,
           $m$WHEN endpoint='https://cloudcode-pa.googleapis.com/v1internal:generateContent'$m$,
           $m$WHEN endpoint IN ('https://api.kimi.ai/coding/v1','https://api.kimi.com/coding/v1')
               THEN 'responses'
           WHEN endpoint IN ('https://api.kimi.ai/coding/v1/messages','https://api.kimi.com/coding/v1/messages')
               THEN 'messages'
           WHEN endpoint='https://cloudcode-pa.googleapis.com/v1internal:generateContent'$m$),
          ('relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea)'::regprocedure,
           $m$'https://api.kimi.ai/coding/v1/chat/completions'$m$,
           $m$'https://api.kimi.ai/coding/v1/chat/completions',
               'https://api.kimi.ai/coding/v1','https://api.kimi.com/coding/v1',
               'https://api.kimi.ai/coding/v1/messages','https://api.kimi.com/coding/v1/messages'$m$),
          ('relay_hosted.web_grant_target(text,uuid,uuid,bytea)'::regprocedure,
           $m$'https://api.kimi.ai/coding/v1/chat/completions'$m$,
           $m$'https://api.kimi.ai/coding/v1/chat/completions',
               'https://api.kimi.ai/coding/v1','https://api.kimi.com/coding/v1',
               'https://api.kimi.ai/coding/v1/messages','https://api.kimi.com/coding/v1/messages'$m$)
        ) changes(procedure_id,source,patched)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected Kimi grant contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
