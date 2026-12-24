-- The worker needs the same workspace clock as the locked claim. Only
-- return a scheduling hint for an authorized quote, never a send permit.
CREATE FUNCTION relay_hosted.request_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea, affinity bytea)
    RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE choices jsonb; position_us bigint;
BEGIN
    choices:=CASE WHEN affinity IS NULL
        THEN relay_hosted.request_text_candidates(origin,rid,aid,kid,tag)
        ELSE relay_hosted.warm_text_candidates(origin,rid,aid,kid,tag,affinity) END;
    IF choices IS NULL THEN RETURN NULL; END IF;
    SELECT (extract(epoch FROM relay_hosted.text_dispatch_rank(r.workspace_id,r.started_at))*1000000)::bigint
        INTO position_us FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=(rid,aid,kid,tag) AND r.execution='reserved';
    IF position_us IS NULL THEN RETURN NULL; END IF;
    RETURN choices || jsonb_build_object('rank_us',position_us);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,bytea) FROM PUBLIC;
