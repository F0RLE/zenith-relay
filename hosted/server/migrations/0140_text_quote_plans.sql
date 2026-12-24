-- A quote can call these helpers once per physical supplier. Cache their
-- plans within each connection, not the answers. Keep the same checks on
-- the locked claim and on the policy-constrained backup path.
CREATE OR REPLACE FUNCTION relay_hosted.text_request_purchase_bound(
    p relay_hosted.text_supply_binding, r relay_hosted.text_requests, stamp timestamptz)
    RETURNS bigint LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF (p.base_url NOT LIKE '%/v1/messages' OR relay_hosted.message_thread_supply_matches(p,r,stamp))
        IS NOT TRUE THEN RETURN NULL; END IF;
    IF EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x WHERE x.request_id=r.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x
            JOIN LATERAL relay_hosted.active_gemini_caches(r.workspace_id,r.key_id,stamp+interval '5 seconds') c ON c.id=x.cache_id
            CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check(p.id,p.rate_revision,r.workspace_id,stamp) e
            WHERE x.request_id=r.id AND c.item=p.id AND (NOT r.streaming OR e.sse))
        THEN RETURN NULL; END IF;
    RETURN relay_hosted.text_transport_purchase_bound(p,r.workspace_id,r.streaming,r.input_bound,
        r.output_bound,r.cache_policy,r.websocket_features,stamp);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_cost_bound(sized integer, output_cap integer,
    input_rate numeric, cached_rate numeric, output_rate numeric)
    RETURNS bigint LANGUAGE plpgsql IMMUTABLE STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN ceil(sized*greatest(input_rate,cached_rate)+output_cap*output_rate)::bigint;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_transport_purchase_bound(p relay_hosted.text_supply_binding, space uuid,
    streaming boolean, sized integer, output_cap integer, policy smallint, features smallint, stamp timestamptz)
    RETURNS bigint LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN (
        SELECT CASE WHEN r.context_bands='[]' THEN relay_hosted.text_cost_bound($4,$5,
            greatest(r.input_rate,CASE WHEN $6&1<>0 THEN c.short_rate END,CASE WHEN $6&2<>0 THEN c.long_rate END),
            r.cached_rate,r.output_rate)
            ELSE relay_hosted.text_terms_bound(relay_hosted.text_purchase_terms(r),$4,$5,$6) END
        FROM relay_hosted.text_purchase_rates r
        LEFT JOIN relay_hosted.text_cache_purchase_rates c USING(item,revision)
        WHERE (r.item,r.revision)=((p).id,(p).rate_revision) AND
            CASE WHEN $7 IS NULL THEN relay_hosted.text_cache_purchase_bound($1,$2,$3,$4,$5,$6,$8) IS NOT NULL
            ELSE EXISTS(SELECT FROM relay_hosted.fresh_text_websocket_check(($1).id,($1).rate_revision,$2,$8) e
                WHERE (e.features & $7)=$7
                    AND CASE WHEN $6=4 THEN e.explicit_without_breakpoints ELSE (e.lifetimes & $6)=$6 END
                    AND relay_hosted.text_cache_rates_cover($6,c.short_rate,c.long_rate))
            END
    );
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_cache_purchase_bound(p relay_hosted.text_supply_binding, space uuid,
    streaming boolean, sized integer, output_cap integer, policy smallint, stamp timestamptz)
    RETURNS bigint LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF output_cap=0 AND (streaming OR policy NOT BETWEEN 1 AND 3) THEN RETURN NULL; END IF;
    IF policy=0 THEN RETURN relay_hosted.text_cost_bound(sized,output_cap,p.input_rate,p.cached_rate,p.output_rate); END IF;
    RETURN (SELECT relay_hosted.text_cost_bound($4,$5,greatest((p).input_rate,
        CASE WHEN $6&1<>0 THEN c.short_rate END,CASE WHEN $6&2<>0 THEN c.long_rate END),
        (p).cached_rate,(p).output_rate)
        FROM relay_hosted.text_cache_purchase_rates c
        JOIN LATERAL (
            SELECT e.valid_until,e.lifetimes,e.explicit_without_breakpoints FROM relay_hosted.text_cache_checks e
            WHERE (e.item,e.revision,e.workspace_id,e.streaming,e.prewarm)=(c.item,c.revision,$2,$3,$5=0)
                AND e.checked_at<=$7 ORDER BY e.checked_at DESC LIMIT 1
        ) e ON e.valid_until>$7 AND (CASE WHEN $6=4 THEN e.explicit_without_breakpoints
            ELSE (e.lifetimes&$6)=$6 END)
        WHERE (c.item,c.revision)=((p).id,(p).rate_revision)
            AND relay_hosted.text_cache_rates_cover($6,c.short_rate,c.long_rate));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_probe_in_flight(source uuid)
    RETURNS boolean LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN EXISTS(SELECT FROM relay_hosted.text_check_attempts j
        WHERE j.source_id=source AND j.claimed AND j.expires_at>clock_timestamp()
        AND NOT EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=j.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.operation_id=j.id))
    OR EXISTS(SELECT FROM relay_hosted.source_probe_attempts a
        JOIN relay_hosted.source_probe_jobs j ON j.lease=a.id
        WHERE a.source_id=source AND a.finished_at IS NULL AND j.due_at>clock_timestamp());
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_source_state(src uuid, model_id text, cost bigint, stamp timestamptz)
    RETURNS text LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN CASE
    WHEN EXISTS(SELECT FROM relay_hosted.text_route_waits w WHERE (w.source_id,w.model)=(src,model_id) AND w.not_before>stamp)
        THEN 'blocked'
    WHEN relay_hosted.text_probe_in_flight(src) OR relay_hosted.text_capacity_busy(src) THEN 'busy'
    WHEN EXISTS (
        SELECT FROM (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c
            WHERE c.source_id=src ORDER BY c.revision DESC LIMIT 1) cap
        LEFT JOIN relay_hosted.text_purchase_periods m ON m.source_id=src
            AND m.month_utc=date_trunc('month',stamp AT TIME ZONE 'UTC')::date
        WHERE cap.limit_micro_usd IS NOT NULL AND (
            coalesce(m.unpriced,false) OR coalesce(m.accounted_micro_usd+m.outstanding_micro_usd,0)+cost>cap.limit_micro_usd)
    ) THEN 'blocked'
    ELSE 'ready' END;
END $$;
