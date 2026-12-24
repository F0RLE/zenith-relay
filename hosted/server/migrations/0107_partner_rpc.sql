-- These are fixed grant destinations, not generic key or user-defined RPC hosts.
DO $migration$
DECLARE
    target regprocedure;
    pattern text;
    replacement text;
    original text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          -- The same endpoint may carry either an OAuth grant or an API key.
          -- Pass only the credential class to the private text scheduler.
          ('relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)'::regprocedure,
           $m$'endpoint',i.base_url,$m$,
           $m$'endpoint',i.base_url,'source_grant',i.base_url LIKE 'https://%' AND EXISTS(
                SELECT FROM relay_hosted.source_grant_capacity g
                WHERE (g.installation_id,g.connection_id)=(control.installation_id,i.source_id)),$m$),
          ('relay_hosted.text_endpoint_wire(text)'::regprocedure,
           $m$WHEN endpoint IN ('https://api.kimi.com/coding/v1/chat/completions',$m$,
           $m$WHEN endpoint='https://cloudcode-pa.googleapis.com/v1internal:generateContent' THEN 'gemini'
           WHEN endpoint IN ('https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage',
               'https://api.kimi.com/coding/v1/chat/completions',$m$),
          ('relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea)'::regprocedure,
           $m$'https://api.individual.githubcopilot.com/chat/completions'$m$,
           $m$'https://api.individual.githubcopilot.com/chat/completions',
               'https://cloudcode-pa.googleapis.com/v1internal:generateContent',
               'https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage'$m$),
          ('relay_hosted.web_grant_target(text,uuid,uuid,bytea)'::regprocedure,
           $m$'https://api.individual.githubcopilot.com/chat/completions'$m$,
           $m$'https://api.individual.githubcopilot.com/chat/completions',
               'https://cloudcode-pa.googleapis.com/v1internal:generateContent',
               'https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage'$m$)
        ) changes(procedure_id,source,patched)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected partner RPC contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
