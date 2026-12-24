-- This fixture has two single-slot suppliers. A reservation is pending
-- until claimed or released, not necessarily eligible to take a permit.
edges AS (
    -- Group simultaneous arrivals, handoffs and closes before counting.
    SELECT tick,sum(pending)::bigint AS pending,sum(held)::bigint AS held
    FROM requests r CROSS JOIN LATERAL (VALUES
        (r.started_at,1,0),
        (coalesce(r.claimed_at,r.closed_at,statement_timestamp()),-1,0),
        (r.claimed_at,0,1),
        (CASE WHEN r.claimed_at IS NOT NULL THEN coalesce(r.closed_at,statement_timestamp()) END,0,-1)
    ) AS changes(tick,pending,held)
    WHERE tick IS NOT NULL GROUP BY tick
), spans AS (
    SELECT (extract(epoch FROM (lead(tick) OVER w-tick))*1e6)::bigint AS us,
        sum(pending) OVER w AS pending,sum(held) OVER w AS held
    FROM edges WINDOW w AS (ORDER BY tick)
), pressure AS (
    SELECT jsonb_build_object(
        'peak_pending',max(pending),'peak_held',max(held),
        'pending_request_us',sum(pending*us),'occupied_slot_us',sum(held*us),
        'both_free_pending_us',sum(CASE WHEN pending>0 AND held=0 THEN us ELSE 0 END),
        'one_free_pending_us',sum(CASE WHEN pending>0 AND held=1 THEN us ELSE 0 END),
        'full_pending_us',sum(CASE WHEN pending>0 AND held=2 THEN us ELSE 0 END)
    ) AS totals FROM spans WHERE us>0
), handoffs AS (
    -- Same physical supplier, not the supplier advertised by the offer.
    -- Exclude inter-arrival gaps: this successor was already waiting at close.
    SELECT (extract(epoch FROM (claimed_at-previous_close))*1e6)::bigint AS gap_us
    FROM (
        SELECT started_at,claimed_at,
            lag(closed_at) OVER (PARTITION BY source_id ORDER BY claimed_at) AS previous_close
        FROM requests WHERE claimed_at IS NOT NULL AND source_id IS NOT NULL
    ) s WHERE started_at<=previous_close
)
SELECT (SELECT totals FROM pressure) || jsonb_build_object(
    'handoff', (SELECT jsonb_build_object('samples',count(*),
        'p50_p95_us',percentile_disc(ARRAY[0.5,0.95]) WITHIN GROUP (ORDER BY gap_us)) FROM handoffs),
    'held_p50_p95_us',percentile_disc(ARRAY[0.5,0.95]) WITHIN GROUP (ORDER BY
        (extract(epoch FROM (closed_at-claimed_at))*1e6)::bigint),
    'reserved',count(*) FILTER (WHERE execution='reserved'),
    'dispatched',count(*) FILTER (WHERE execution='dispatched'),
    'waiting',count(*) FILTER (WHERE dispatch_wait_until>statement_timestamp()),
    'claimed',count(claimed_at),'closed',count(closed_at),
    'terminal',count(observed_at),'applied',count(applied_at),
    'window_us',(extract(epoch FROM (statement_timestamp()-min(started_at)))*1e6)::bigint,
    'first_claim_us',(extract(epoch FROM (min(claimed_at)-min(started_at)))*1e6)::bigint,
    'held_us',(extract(epoch FROM sum(coalesce(closed_at,statement_timestamp())-claimed_at))*1e6)::bigint,
    'claim_to_terminal_us',(extract(epoch FROM sum(observed_at-claimed_at))*1e6)::bigint,
    'terminal_to_apply_us',(extract(epoch FROM sum(applied_at-observed_at))*1e6)::bigint,
    'idle_since_close_us',CASE WHEN count(claimed_at) FILTER (WHERE closed_at IS NULL)=0
        THEN (extract(epoch FROM (statement_timestamp() -
            max(closed_at) FILTER (WHERE claimed_at IS NOT NULL)))*1e6)::bigint END)
FROM requests
