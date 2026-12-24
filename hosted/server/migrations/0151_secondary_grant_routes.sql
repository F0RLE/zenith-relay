-- Copilot approves a single origin and wire. Do not register origin aliases
-- for other credentials. The Muse /v1 root already accepts metered keys.
DO $migration$
DECLARE
    target regprocedure;
    pattern text;
    replacement text;
    original text;
    roots text;
    chats text;
    messages text;
    first_chat constant text := quote_literal('https://api.individual.githubcopilot.com/chat/completions');
BEGIN
    SELECT string_agg(quote_literal(root), ','),
           string_agg(quote_literal(root || '/chat/completions'), ','),
           string_agg(quote_literal(root || '/v1/messages'), ',')
    INTO roots, chats, messages
    FROM (VALUES ('https://api.individual.githubcopilot.com'),
                 ('https://api.business.githubcopilot.com'),
                 ('https://api.enterprise.githubcopilot.com'),
                 ('https://api.githubcopilot.com')) AS origins(root);
    FOR target, pattern, replacement IN
        SELECT * FROM (VALUES
          ('relay_hosted.text_endpoint_wire(text)'::regprocedure,
           first_chat || ') THEN ''chat_completions''',
           chats || ') THEN ''chat_completions'' WHEN endpoint IN (' || roots ||
           ') THEN ''responses'' WHEN endpoint IN (' || messages || ') THEN ''messages'''),
          ('relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea)'::regprocedure,
           first_chat, chats || ',' || roots || ',' || messages),
          ('relay_hosted.web_grant_target(text,uuid,uuid,bytea)'::regprocedure,
           first_chat, chats || ',' || roots || ',' || messages || ',''https://api.meta.ai/v1''')
        ) changes(procedure_id, source, patched)
    LOOP
        original := pg_get_functiondef(target);
        IF array_length(string_to_array(original, pattern), 1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected secondary grant contract: %', target;
        END IF;
        EXECUTE replace(original, pattern, replacement);
    END LOOP;
END $migration$;
