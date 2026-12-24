-- Keep recent service times on the approved window, not in a second request
-- log. A binding identifies the model and wire. A stream, a cache hit and a
-- much larger completion are not interchangeable latency observations.
CREATE TYPE relay_hosted.text_api_sample AS (
    item uuid, streaming boolean, cache_hit boolean, input_band integer, output_band integer,
    observed_at timestamptz, elapsed interval
);
ALTER TABLE relay_hosted.text_api_windows
    ADD COLUMN samples relay_hosted.text_api_sample[] NOT NULL DEFAULT '{}'
        CHECK (cardinality(samples)<=16),
    ADD COLUMN growth_after timestamptz;

CREATE OR REPLACE FUNCTION relay_hosted.configure_text_api_window(src uuid, maximum integer)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    IF maximum=1 THEN
        DELETE FROM relay_hosted.text_api_windows WHERE source_id=src;
        RETURN;
    END IF;
    INSERT INTO relay_hosted.text_api_windows(source_id,installation_id,provider_revision,proxy_revision,ceiling)
    SELECT src,g.installation_id,g.provider_revision,g.proxy_revision,maximum
    FROM relay_hosted.text_live_generations g
    WHERE g.source_id=src
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.source_id=src)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity v WHERE v.connection_id=src)
        AND EXISTS(SELECT FROM relay_hosted.text_inventory i
            WHERE (i.source_id,i.provider_revision,i.proxy_revision)=(src,g.provider_revision,g.proxy_revision)
                AND i.local_source IS NULL)
    ON CONFLICT (source_id) DO UPDATE SET installation_id=excluded.installation_id,
        provider_revision=excluded.provider_revision,proxy_revision=excluded.proxy_revision,
        ceiling=excluded.ceiling,slots=1,successes=0,changed_at=clock_timestamp(),
        samples='{}',growth_after=NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'expected an active API source'; END IF;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.clear_supplier_incident() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
DECLARE sent timestamptz; target uuid; src uuid; provider_rev bigint; proxy_rev bigint;
    attempt_id_sent uuid; streamed boolean; w relay_hosted.text_api_windows;
    sample relay_hosted.text_api_sample; baseline interval; grow boolean; streak integer;
BEGIN
    IF NOT EXISTS (SELECT FROM relay_hosted.text_supplier_incidents)
        AND NOT EXISTS (SELECT FROM relay_hosted.text_api_windows) THEN RETURN NEW; END IF;
    SELECT r.claimed_at,a.item,i.source_id,i.provider_revision,i.proxy_revision,r.attempt_id,r.streaming
        INTO sent,target,src,provider_rev,proxy_rev,attempt_id_sent,streamed
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE r.id=NEW.request_id AND r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
            AND NEW.observed_at<r.close_by;
    IF NOT FOUND THEN RETURN NEW; END IF;
    DELETE FROM relay_hosted.text_supplier_incidents f
        WHERE f.item=target AND (f.reported_at IS NULL OR f.reported_at<sent)
            AND f.attempt<>attempt_id_sent;
    IF NEW.input_tokens IS NULL OR NEW.output_tokens IS NULL OR sent IS NULL
        OR NEW.observed_at<=sent THEN RETURN NEW; END IF;
    SELECT * INTO w FROM relay_hosted.text_api_windows v
        WHERE (v.source_id,v.provider_revision,v.proxy_revision)=(src,provider_rev,proxy_rev)
            AND v.slots<v.ceiling AND v.changed_at<=sent
            AND (v.growth_after IS NULL OR v.growth_after<=sent) FOR UPDATE;
    IF NOT FOUND OR relay_hosted.text_api_available(src)>0
        OR EXISTS(SELECT FROM relay_hosted.text_supplier_incidents f WHERE f.item=target)
        OR NOT EXISTS(SELECT FROM relay_hosted.text_requests r
            JOIN relay_hosted.text_offers o ON o.id=r.offer_id
            WHERE r.execution='reserved' AND r.dispatch_wait_until>statement_timestamp()
                AND EXISTS(SELECT FROM relay_hosted.text_supply_members(r,o) m WHERE m.item=target))
        THEN RETURN NEW; END IF;

    -- Both timestamps come from PostgreSQL. Exclude admission, queueing and
    -- settlement. Slow service only pauses growth; it is not a route failure.
    sample:=(target,streamed,NEW.cached_tokens>0,
        width_bucket(NEW.input_tokens,ARRAY[512,2048,8192,32768,131072]::bigint[]),
        width_bucket(NEW.output_tokens,ARRAY[64,256,1024,4096,16384]::bigint[]),
        NEW.observed_at,NEW.observed_at-sent);
    SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY s.elapsed) INTO baseline
    FROM unnest(w.samples) s
    WHERE (s.item,s.streaming,s.input_band,s.output_band)=(target,streamed,sample.input_band,sample.output_band)
        AND s.cache_hit IS NOT DISTINCT FROM sample.cache_hit
        AND s.observed_at BETWEEN NEW.observed_at-interval '5 minutes' AND NEW.observed_at
    HAVING count(*)>=2;
    IF sample.elapsed>=greatest(baseline*1.5,baseline+interval '25 milliseconds') THEN
        UPDATE relay_hosted.text_api_windows SET successes=0,growth_after=clock_timestamp()+interval '30 seconds'
            WHERE source_id=src;
        RETURN NEW;
    END IF;
    -- A long idle gap requires fresh demand. Never count a late sibling
    -- from a previous width, cooldown or slowdown toward the next increase.
    streak:=CASE WHEN (w.samples[1]).observed_at>=NEW.observed_at-interval '5 minutes'
        THEN w.successes+1 ELSE 1 END;
    grow:=streak>=4*w.slots;
    UPDATE relay_hosted.text_api_windows SET
        samples=ARRAY[sample]||w.samples[1:15],growth_after=NULL,
        successes=CASE WHEN grow THEN 0 ELSE streak END,
        slots=slots+grow::integer,changed_at=CASE WHEN grow THEN clock_timestamp() ELSE changed_at END
        WHERE source_id=src;
    RETURN NEW;
END $$;
