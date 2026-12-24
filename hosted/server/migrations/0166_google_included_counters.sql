-- These are included observations, not balances or proofs for buying a
-- fallback. Keep the existing lease, revision, deadline and claim fences.
ALTER TYPE relay_hosted.included_evidence ADD VALUE 'provider_counter';

CREATE FUNCTION relay_hosted.valid_google_window(w jsonb, live jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT w->>'unit'='basis_points' AND w->>'limit'='10000'
        AND a - ARRAY['bucket','period','confirmedExhaustion']
            = '{"origin":"provider_counter","funding":"included"}'::jsonb
        AND CASE WHEN w->>'remaining'='0' THEN a->'confirmedExhaustion'='true'::jsonb
            ELSE NOT a ? 'confirmedExhaustion' END
        AND CASE live->>'endpoint'
            WHEN 'https://generativelanguage.googleapis.com/v1beta/interactions' THEN
                w->>'model' IS NULL AND w->>'periodSeconds' IS NULL AND NOT a ?| ARRAY['period','bucket']
            WHEN 'https://cloudcode-pa.googleapis.com/v1internal:generateContent' THEN
                jsonb_typeof(w->'model')='string'
                AND (w->>'model') COLLATE "C" ~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
                AND (live->'catalog_ids' ? (w->>'model') OR w->>'retainedAtMs' IS NOT NULL)
                AND CASE w->>'periodSeconds'
                    WHEN '18000' THEN a->>'period'='rolling' AND a->>'bucket'='5h'
                    WHEN '604800' THEN a->>'period'='fixed' AND a->>'bucket'='weekly'
                    ELSE w->>'periodSeconds' IS NULL AND NOT a ?| ARRAY['period','bucket']
                END
            ELSE false
        END
    FROM (SELECT w->'attribution' AS a) fields
$$;
REVOKE ALL ON FUNCTION relay_hosted.valid_google_window(jsonb,jsonb) FROM PUBLIC;

-- Extend the closed plan-specific branch only. Common numeric, size, age,
-- proxy and partial-window checks still apply before storing any window.
CREATE OR REPLACE FUNCTION relay_hosted.record_included_quota(
    iid uuid, src uuid, live jsonb, quota jsonb, stamp timestamptz)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE observed bigint; stamp_ms bigint; w jsonb; deadline bigint; blocked bigint; reset_ms bigint;
    plan text; google boolean; deadlines jsonb:='{}';
BEGIN
    SELECT g.plan_connector INTO plan FROM relay_hosted.source_grant_capacity g
        WHERE (g.installation_id,g.connection_id)=(iid,src) AND g.included;
    IF NOT FOUND OR (live->>'uses_proxy')::boolean IS NOT FALSE
        OR pg_column_size(quota)>262144 OR jsonb_typeof(quota)<>'object' THEN RETURN; END IF;
    google:=plan IS NULL AND coalesce(live->>'endpoint','') IN (
        'https://generativelanguage.googleapis.com/v1beta/interactions',
        'https://cloudcode-pa.googleapis.com/v1internal:generateContent');
    IF NOT google AND relay_hosted.subscription_endpoint(coalesce(plan,'kimi_code'),live->>'endpoint') IS NOT TRUE
        THEN RETURN; END IF;
    IF quota - ARRAY['observedAtMs','windows'] <> '{}'::jsonb
        OR jsonb_typeof(quota->'observedAtMs') IS DISTINCT FROM 'number'
        OR quota->>'observedAtMs' !~ '^[1-9][0-9]{0,15}$'
        OR jsonb_typeof(quota->'windows') IS DISTINCT FROM 'array' THEN RETURN; END IF;
    observed:=(quota->>'observedAtMs')::bigint;
    stamp_ms:=floor(extract(epoch FROM stamp)*1000)::bigint;
    IF observed NOT BETWEEN stamp_ms-45000 AND stamp_ms+1000
        OR jsonb_array_length(quota->'windows') NOT BETWEEN 1 AND 512 THEN RETURN; END IF;
    FOR w IN SELECT value FROM jsonb_array_elements(quota->'windows') LOOP
        IF jsonb_typeof(w)<>'object' THEN RETURN; END IF;
        IF w - ARRAY['model','periodSeconds','unit','limit','remaining','resetAtMs','attribution','retainedAtMs'] <> '{}'::jsonb
            OR jsonb_typeof(w->'limit') IS DISTINCT FROM 'number'
            OR jsonb_typeof(w->'remaining') IS DISTINCT FROM 'number'
            OR w->>'limit' !~ '^[1-9][0-9]{0,19}$' OR w->>'remaining' !~ '^[0-9]{1,20}$'
            OR jsonb_typeof(w->'attribution') IS DISTINCT FROM 'object'
            OR EXISTS (SELECT FROM jsonb_each(w) f WHERE f.key IN ('periodSeconds','resetAtMs','retainedAtMs')
                AND f.value<>'null'::jsonb AND (jsonb_typeof(f.value)<>'number'
                    OR f.value::text !~ '^[1-9][0-9]{0,15}$')) THEN RETURN; END IF;
        IF (w->>'limit')::numeric>18446744073709551615 OR (w->>'remaining')::numeric>(w->>'limit')::numeric
            OR (w->>'retainedAtMs' IS NOT NULL AND ((w->>'retainedAtMs')::bigint>observed
                OR w->>'remaining'<>'0' OR w->>'resetAtMs' IS NULL)) THEN RETURN; END IF;
        IF google THEN
            IF relay_hosted.valid_google_window(w,live) IS NOT TRUE THEN RETURN; END IF;
        ELSIF plan='minimax_plan' THEN
            IF relay_hosted.valid_plan_window(w) IS NOT TRUE
                OR (w->>'model' IS NOT NULL AND w->>'retainedAtMs' IS NULL
                    AND (live->'catalog_ids' ? (w->>'model')) IS NOT TRUE)
                THEN RETURN; END IF;
        ELSIF w->>'unit'='basis_points' THEN
            IF w->>'model' IS NOT NULL OR w->>'limit'<>'10000' OR w->>'resetAtMs' IS NULL
                OR (CASE w->>'periodSeconds'
                    WHEN '18000' THEN w->'attribution' =
                        '{"origin":"subscription_usage","funding":"included","period":"rolling"}'::jsonb
                    WHEN '604800' THEN w->'attribution' =
                        '{"origin":"subscription_usage","funding":"included","period":"fixed"}'::jsonb
                    ELSE w->>'periodSeconds' IS NULL AND w->'attribution' =
                        '{"origin":"subscription_usage","funding":"included","period":"fixed","bucket":"month-total"}'::jsonb
                    END) IS NOT TRUE THEN RETURN; END IF;
        ELSIF w->>'model' IS NOT NULL OR w->>'unit' IS DISTINCT FROM 'credits'
            OR (w->'attribution') - 'period' <> '{"origin":"subscription_usage","funding":"included"}'::jsonb
            OR (w->'attribution' ? 'period' AND (w#>>'{attribution,period}' IN ('rolling','fixed')) IS NOT TRUE)
            THEN RETURN; END IF;
        reset_ms:=(w->>'resetAtMs')::bigint;
        IF reset_ms<=observed THEN RETURN; END IF;
        IF reset_ms>stamp_ms THEN deadline:=least(deadline,reset_ms); END IF;
        IF w->>'remaining'='0' AND w->>'model' IS NULL THEN
            blocked:=greatest(blocked,coalesce(reset_ms,observed+900000));
        END IF;
    END LOOP;
    IF google OR plan='minimax_plan' THEN
        SELECT jsonb_object_agg(scope,jsonb_strip_nulls(jsonb_build_object('blocked',empty_ms,'positive',positive_ms)))
        INTO deadlines FROM (
            SELECT lower(coalesce(win->>'model','') COLLATE "C") AS scope,
                max(coalesce((win->>'resetAtMs')::bigint,observed+900000))
                    FILTER (WHERE win->>'remaining'='0') AS empty_ms,
                max(least((win->>'resetAtMs')::bigint,observed+900000))
                    FILTER (WHERE win->>'remaining'<>'0' AND win->>'retainedAtMs' IS NULL) AS positive_ms
            FROM jsonb_array_elements(quota->'windows') win GROUP BY 1
        ) grouped;
    END IF;
    INSERT INTO relay_hosted.source_grant_quota AS old
        (installation_id,connection_id,provider_revision,observation,blocked_until_ms,model_deadlines)
    VALUES(iid,src,(live->>'provider_revision')::bigint,quota,blocked,deadlines)
    ON CONFLICT (installation_id,connection_id) DO UPDATE SET
        provider_revision=excluded.provider_revision,observation=excluded.observation,
        blocked_until_ms=excluded.blocked_until_ms,model_deadlines=excluded.model_deadlines
    WHERE old.provider_revision<>excluded.provider_revision
        OR (old.observation->>'observedAtMs')::bigint<observed;
    IF FOUND AND deadline IS NOT NULL AND deadline<stamp_ms+900000 THEN
        UPDATE relay_hosted.web_catalog_schedule
        SET next_at=least(next_at,greatest(stamp+interval '1 minute',to_timestamp(deadline/1000.0)+interval '1 second'))
        WHERE (installation_id,source_id)=(iid,src);
    END IF;
END $$;

-- Deadline projection is scoped to either the exact model or the whole
-- subscription. Never label a Google counter as a Kimi usage reading.
CREATE OR REPLACE FUNCTION relay_hosted.text_claim_evidence(
    installation uuid, src uuid, provider_rev bigint, model text, stamp timestamptz
) RETURNS relay_hosted.included_evidence
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    SELECT (CASE WHEN greatest(q.positive_until_ms,(q.model_deadlines->''->>'positive')::bigint,
                    (q.model_deadlines->lower($4 COLLATE "C")->>'positive')::bigint)
                    >extract(epoch FROM $5)*1000
        THEN CASE WHEN g.plan_connector='minimax_plan' THEN 'key_plan_remains'
                  WHEN g.plan_connector='kimi_code' THEN 'key_subscription_usage'
                  WHEN q.positive_until_ms IS NOT NULL THEN 'subscription_usage'
                  ELSE 'provider_counter' END
        WHEN g.plan_connector IS NOT NULL THEN 'subscription_key'
        ELSE 'grant' END)::relay_hosted.included_evidence
    FROM relay_hosted.source_grant_capacity g
    LEFT JOIN relay_hosted.source_grant_quota q
        ON (q.installation_id,q.connection_id,q.provider_revision)=($1,$2,$3)
    WHERE (g.installation_id,g.connection_id)=($1,$2) AND g.included
$$;
