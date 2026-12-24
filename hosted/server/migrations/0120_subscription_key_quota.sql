-- Project scoped deadlines on refresh, not by scanning windows on each
-- selection or dispatch. The empty key is the plan-wide counter only.
ALTER TABLE relay_hosted.source_grant_quota
    ADD COLUMN model_deadlines jsonb NOT NULL DEFAULT '{}';

CREATE FUNCTION relay_hosted.valid_plan_window(w jsonb) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT (w->>'unit'='credits' OR (w->>'unit'='basis_points' AND w->>'limit'='10000'))
        AND (w->>'model' IS NULL OR (jsonb_typeof(w->'model')='string'
            AND (w->>'model') COLLATE "C" ~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
            AND relay_hosted.subscription_model('minimax_plan',w->>'model')))
        AND a - ARRAY['bucket','group','period','confirmedExhaustion']
            = '{"origin":"plan_remains","funding":"included"}'::jsonb
        AND (NOT a ? 'group' OR (w->>'model' IS NOT NULL AND (a->>'group'='minimax-m'
            OR (a->>'group'='minimax-interval' AND a->>'bucket'='interval'))))
        AND ((a->>'bucket'='weekly' AND w->>'periodSeconds'='604800'
                AND (NOT a ? 'period' OR a->>'period'='fixed'))
            OR (a->>'bucket'='interval' AND w->>'periodSeconds'='18000' AND a->>'period' IN ('fixed','rolling')))
        AND (NOT a ? 'confirmedExhaustion' OR (a->'confirmedExhaustion'='true'::jsonb
            AND w->>'unit'='basis_points' AND w->>'remaining'='0'
            AND w->>'resetAtMs' IS NOT NULL AND a->>'period'='fixed'))
    FROM (SELECT w->'attribution' AS a) fields
$$;
REVOKE ALL ON FUNCTION relay_hosted.valid_plan_window(jsonb) FROM PUBLIC;

-- Keep the Kimi reader's closed numeric shape and revision fence. A MiniMax
-- key can share a host with a paid key, never a counter or a billing mode.
CREATE OR REPLACE FUNCTION relay_hosted.record_included_quota(
    iid uuid, src uuid, live jsonb, quota jsonb, stamp timestamptz)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE observed bigint; stamp_ms bigint; w jsonb; deadline bigint; blocked bigint; reset_ms bigint;
    plan text; deadlines jsonb:='{}';
BEGIN
    SELECT g.plan_connector INTO plan FROM relay_hosted.source_grant_capacity g
        WHERE (g.installation_id,g.connection_id)=(iid,src) AND g.included;
    IF NOT FOUND OR (live->>'uses_proxy')::boolean IS NOT FALSE
        OR pg_column_size(quota)>262144 OR jsonb_typeof(quota)<>'object'
        -- Of the OAuth grants only regional Kimi exposes this counter.
        OR relay_hosted.subscription_endpoint(coalesce(plan,'kimi_code'),live->>'endpoint') IS NOT TRUE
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
        IF plan='minimax_plan' THEN
            IF relay_hosted.valid_plan_window(w) IS NOT TRUE
                OR (w->>'model' IS NOT NULL AND w->>'retainedAtMs' IS NULL
                    AND (live->'catalog_ids' ? (w->>'model')) IS NOT TRUE)
                THEN RETURN; END IF;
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
    IF plan='minimax_plan' THEN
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

-- The same supply function gates the quote and locked claim. A blocked
-- counter never changes the account-only decision or permits a paid backup.
DO $migration$
DECLARE
    supply regprocedure:='relay_hosted.authorized_text_request_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)'::regprocedure;
    claim regprocedure:='relay_hosted.claim_bound_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint)'::regprocedure;
    target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          ('relay_hosted.finish_web_catalog_refresh(text,uuid,text[],jsonb,jsonb)'::regprocedure,
           'record_included_quota(iid,job.source_id,live,',
           $m$record_included_quota(iid,job.source_id,live||jsonb_build_object('catalog_ids',ids),$m$),
          (supply,'AND quota.blocked_until_ms>extract(epoch FROM $3)*1000)',
           $m$AND greatest(quota.blocked_until_ms,
                        (quota.model_deadlines->lower(s.model COLLATE "C")->>'blocked')::bigint)>extract(epoch FROM $3)*1000)
                AND NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity g
                    JOIN relay_hosted.service_control c ON c.installation_id=g.installation_id
                    WHERE c.qualification_scope_ref=(o).scope_id AND g.connection_id=s.source_id
                      AND g.plan_connector IS NOT NULL AND (
                        NOT relay_hosted.subscription_model(g.plan_connector,s.model)
                        OR NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w
                            WHERE (w.installation_id,w.source_id,w.endpoint,w.plan_connector)=
                                (g.installation_id,g.connection_id,s.base_url,g.plan_connector)
                              AND w.committed_at IS NOT NULL AND w.edit_target IS NULL)))$m$),
          (claim,$m$AND q.positive_until_ms>extract(epoch FROM stamp)*1000$m$,
           $m$AND greatest(q.positive_until_ms,(q.model_deadlines->''->>'positive')::bigint,
                         (q.model_deadlines->lower(p.model COLLATE "C")->>'positive')::bigint)
                         >extract(epoch FROM stamp)*1000$m$),
          (claim,$m$THEN 'subscription_usage' ELSE 'grant' END$m$,
           $m$THEN CASE g.plan_connector WHEN 'minimax_plan' THEN 'key_plan_remains'
                        WHEN 'kimi_code' THEN 'key_subscription_usage' ELSE 'subscription_usage' END
                  WHEN g.plan_connector IS NOT NULL THEN 'subscription_key' ELSE 'grant' END$m$)
        ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected included supply contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
