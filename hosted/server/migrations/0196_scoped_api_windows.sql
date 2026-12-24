-- The worker defaults an absent api_slots to one. Only a window belonging
-- to an authorized candidate can widen it. Resolve each such source once;
-- leave the ordered projection intact when none match.
CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea, affinity bytea)
    RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE choices jsonb; position_us bigint; widths jsonb;
BEGIN
    choices:=CASE WHEN affinity IS NULL
        THEN relay_hosted.request_text_candidates(origin,rid,aid,kid,tag)
        ELSE relay_hosted.warm_text_candidates(origin,rid,aid,kid,tag,affinity) END;
    IF choices IS NULL THEN RETURN NULL; END IF;
    SELECT (extract(epoch FROM relay_hosted.text_dispatch_rank(r.workspace_id,r.started_at))*1000000)::bigint
        INTO position_us FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=(rid,aid,kid,tag) AND r.execution='reserved';
    IF position_us IS NULL THEN RETURN NULL; END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_api_windows WHERE slots>1) THEN
        SELECT jsonb_object_agg(w.source_id,relay_hosted.text_api_slots(w.source_id))
        INTO widths FROM relay_hosted.text_api_windows w
        WHERE w.slots>1 AND w.source_id IN (
            SELECT c.source FROM jsonb_to_recordset(choices->'items') c(source uuid)
        );
        IF widths IS NOT NULL THEN
            choices:=jsonb_set(choices,'{items}',(
                SELECT jsonb_agg(CASE WHEN widths ? (item->>'source')
                    THEN item || jsonb_build_object('api_slots',widths->(item->>'source'))
                    ELSE item END ORDER BY n)
                FROM jsonb_array_elements(choices->'items') WITH ORDINALITY x(item,n)
            ));
        END IF;
    END IF;
    RETURN choices || jsonb_build_object('rank_us',position_us);
END $$;
