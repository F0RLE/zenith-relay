-- Project the positive counter deadline on observation, not once per
-- generation. A stale, retained or reset window never supplies this evidence.
CREATE FUNCTION relay_hosted.included_positive_until(snapshot jsonb) RETURNS bigint
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT max(least((snapshot->>'observedAtMs')::bigint+900000,(w->>'resetAtMs')::bigint))
    FROM jsonb_array_elements(snapshot->'windows') w
    WHERE w#>>'{attribution,origin}'='subscription_usage'
        AND w#>>'{attribution,funding}'='included' AND w->>'retainedAtMs' IS NULL
        AND (w->>'remaining')::numeric>0
$$;
REVOKE ALL ON FUNCTION relay_hosted.included_positive_until(jsonb) FROM PUBLIC;
ALTER TABLE relay_hosted.source_grant_quota ADD COLUMN positive_until_ms bigint
    GENERATED ALWAYS AS (relay_hosted.included_positive_until(observation)) STORED;

DO $migration$
DECLARE
    claim regprocedure:='relay_hosted.claim_bound_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint)'::regprocedure;
    take_job regprocedure:='relay_hosted.take_web_catalog_refresh(text,uuid[])'::regprocedure;
    original text; pattern text;
BEGIN
    original:=pg_get_functiondef(claim);
    pattern:=$m$AND (q.observation->>'observedAtMs')::bigint>extract(epoch FROM stamp)*1000-900000
                     AND EXISTS(SELECT FROM jsonb_array_elements(q.observation->'windows') w
                         WHERE w#>>'{attribution,origin}'='subscription_usage'
                           AND (w->>'remaining')::numeric>0
                           AND (w->>'resetAtMs' IS NULL OR (w->>'resetAtMs')::bigint>extract(epoch FROM stamp)*1000))$m$;
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected grant claim projection';
    END IF;
    EXECUTE replace(original,pattern,'AND q.positive_until_ms>extract(epoch FROM stamp)*1000');

    -- An earlier manual refresh, failure or process loss must not erase
    -- the recheck scheduled for a known reset. Keep the normal minimum
    -- spacing and ignore expired deadlines and superseded grants.
    original:=pg_get_functiondef(take_job);
    pattern:='claimed_at=excluded.claimed_at,next_at=excluded.next_at;';
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected catalog refresh schedule';
    END IF;
    EXECUTE replace(original,pattern,$m$claimed_at=excluded.claimed_at,
        next_at=least(excluded.next_at,(
            SELECT greatest(stamp+interval '1 minute',to_timestamp(min((w->>'resetAtMs')::bigint)/1000.0)+interval '1 second')
            FROM relay_hosted.source_grant_quota q
            CROSS JOIN LATERAL jsonb_array_elements(q.observation->'windows') w
            WHERE (q.installation_id,q.connection_id,q.provider_revision)=
                (iid,pick.source_id,(pick.binding->>'provider_revision')::bigint)
              AND (w->>'resetAtMs')::bigint BETWEEN floor(extract(epoch FROM stamp)*1000)::bigint+1
                  AND floor(extract(epoch FROM stamp)*1000)::bigint+900000
            HAVING count(*)>0));$m$);
END $migration$;
