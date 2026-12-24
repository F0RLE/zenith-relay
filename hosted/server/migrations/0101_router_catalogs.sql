-- A router's catalog is not its set of published models. Allow a larger
-- bounded observation without raising any admission or execution limits.
ALTER TABLE relay_hosted.web_source_catalogs
    DROP CONSTRAINT web_source_catalogs_models_check,
    ADD CONSTRAINT web_source_catalogs_models_check CHECK (cardinality(models)<=4096);

-- Keep the existing lease, owner, approval, revision and qualification
-- checks. Fail the migration rather than change an unexpected definition.
DO $migration$
DECLARE
    matcher constant text := $m$ IN ('https://router.huggingface.co/v1/messages','https://openrouter.ai/api/v1/messages')$m$;
    target regprocedure;
    before_text text;
    after_text text;
    original text;
    revised text;
BEGIN
    FOR target,before_text,after_text IN
        SELECT * FROM (VALUES
          ('relay_hosted.finish_web_catalog_refresh(text,uuid,text[])'::regprocedure,
           'cardinality(ids)>128',
           $m$cardinality(ids)>(CASE WHEN job.binding->>'endpoint' IN (
               'https://router.huggingface.co/v1','https://router.huggingface.co/v1/chat/completions',
               'https://router.huggingface.co/v1/messages','https://openrouter.ai/api/v1',
               'https://openrouter.ai/api/v1/chat/completions','https://openrouter.ai/api/v1/messages')
               THEN 4096 ELSE 128 END)$m$),
          ('relay_hosted.web_grant_target(text,uuid,uuid,bytea)'::regprocedure,
           $m$w.endpoint='https://router.huggingface.co/v1/chat/completions'$m$,
           $m$w.endpoint IN ('https://router.huggingface.co/v1/chat/completions',
               'https://router.huggingface.co/v1','https://router.huggingface.co/v1/messages')$m$),
          ('relay_hosted.generation_addresses(text)'::regprocedure,
           $m$saved='https://openrouter.ai/api/v1' AS openrouter$m$,
           $m$saved IN ('https://openrouter.ai/api/v1','https://router.huggingface.co/v1') AS openrouter$m$),
          ('relay_hosted.approve_web_source(text,bytea,uuid,text,text,text[],boolean,bytea,bytea)'::regprocedure,
           $m$wire IN ('responses','chat_completions') THEN$m$,
           $m$wire IN ('responses','chat_completions') OR url$m$ || matcher || ' THEN'),
          ('relay_hosted.source_generation_view(uuid,uuid)'::regprocedure,
           'SELECT relay_hosted.text_endpoint_wire(addr) AS wire',
           'SELECT addr,relay_hosted.text_endpoint_wire(addr) AS wire'),
          ('relay_hosted.source_generation_view(uuid,uuid)'::regprocedure,
           $m$c.wire IN ('responses','chat_completions') OR m.model$m$,
           $m$c.wire IN ('responses','chat_completions') OR c.addr$m$ || matcher || ' OR m.model'),
          ('relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet)'::regprocedure,
           $m$wire NOT IN ('responses','chat_completions') AND$m$,
           $m$wire NOT IN ('responses','chat_completions') AND NOT (endpoint$m$ || matcher || ') AND'),
          ('relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet,inet)'::regprocedure,
           $m$wire NOT IN ('responses','chat_completions') AND$m$,
           $m$wire NOT IN ('responses','chat_completions') AND NOT (endpoint$m$ || matcher || ') AND')
        ) changes(procedure_id,pattern,replacement)
        -- Expose the address in the CTE before adding the option predicate.
        ORDER BY CASE WHEN pattern LIKE 'SELECT %' THEN 0 ELSE 1 END
    LOOP
        original := pg_get_functiondef(target);
        IF array_length(string_to_array(original,before_text),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected router contract: %',target;
        END IF;
        revised := replace(original,before_text,after_text);
        EXECUTE revised;
    END LOOP;
END $migration$;
