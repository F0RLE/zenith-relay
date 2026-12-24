-- Private, bounded native counters. The grant owns this record, not the
-- catalog, the displayed model or the wallet. Never copy it into API credit.
CREATE TABLE relay_hosted.source_grant_quota (
    installation_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    provider_revision bigint NOT NULL CHECK (provider_revision>0),
    observation jsonb NOT NULL CHECK (pg_column_size(observation)<=262144),
    blocked_until_ms bigint,
    PRIMARY KEY (installation_id,connection_id),
    FOREIGN KEY (installation_id,connection_id)
        REFERENCES relay_hosted.source_grant_capacity ON DELETE CASCADE
);
REVOKE ALL ON relay_hosted.source_grant_quota FROM PUBLIC;

-- The qualifier has no table access. Accept only the closed numeric
-- projection made by the Kimi subscription reader, never supplier JSON.
CREATE FUNCTION relay_hosted.record_included_quota(
    iid uuid, src uuid, live jsonb, quota jsonb, stamp timestamptz)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE observed bigint; stamp_ms bigint; w jsonb; deadline bigint; blocked bigint; reset_ms bigint;
BEGIN
    IF live->>'endpoint' NOT IN (
        'https://api.kimi.ai/coding/v1','https://api.kimi.com/coding/v1',
        'https://api.kimi.ai/coding/v1/messages','https://api.kimi.com/coding/v1/messages',
        'https://api.kimi.ai/coding/v1/chat/completions','https://api.kimi.com/coding/v1/chat/completions')
        OR (live->>'uses_proxy')::boolean IS NOT FALSE
        OR NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity g
            WHERE (g.installation_id,g.connection_id)=(iid,src) AND g.included)
        OR pg_column_size(quota)>262144 OR jsonb_typeof(quota)<>'object' THEN RETURN; END IF;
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
            OR w->>'model' IS NOT NULL OR w->>'unit' IS DISTINCT FROM 'credits'
            OR jsonb_typeof(w->'limit') IS DISTINCT FROM 'number'
            OR jsonb_typeof(w->'remaining') IS DISTINCT FROM 'number'
            OR w->>'limit' !~ '^[1-9][0-9]{0,19}$' OR w->>'remaining' !~ '^[0-9]{1,20}$'
            OR jsonb_typeof(w->'attribution') IS DISTINCT FROM 'object'
            OR EXISTS (SELECT FROM jsonb_each(w) f WHERE f.key IN ('periodSeconds','resetAtMs','retainedAtMs')
                AND f.value<>'null'::jsonb AND (jsonb_typeof(f.value)<>'number'
                    OR f.value::text !~ '^[1-9][0-9]{0,15}$')) THEN RETURN; END IF;
        IF (w->>'limit')::numeric>18446744073709551615 OR (w->>'remaining')::numeric>(w->>'limit')::numeric
            OR (w->'attribution') - 'period' <> '{"origin":"subscription_usage","funding":"included"}'::jsonb
            OR (w->'attribution' ? 'period' AND (w#>>'{attribution,period}' IN ('rolling','fixed')) IS NOT TRUE)
            OR (w->>'retainedAtMs' IS NOT NULL AND ((w->>'retainedAtMs')::bigint>observed
                OR w->>'remaining'<>'0' OR w->>'resetAtMs' IS NULL)) THEN RETURN; END IF;
        reset_ms:=(w->>'resetAtMs')::bigint;
        IF reset_ms>stamp_ms THEN deadline:=least(deadline,reset_ms); END IF;
        IF w->>'remaining'='0' THEN
            blocked:=greatest(blocked,coalesce(reset_ms,observed+900000));
        END IF;
    END LOOP;
    INSERT INTO relay_hosted.source_grant_quota AS old
        (installation_id,connection_id,provider_revision,observation,blocked_until_ms)
    VALUES(iid,src,(live->>'provider_revision')::bigint,quota,blocked)
    ON CONFLICT (installation_id,connection_id) DO UPDATE SET
        provider_revision=excluded.provider_revision,observation=excluded.observation,
        blocked_until_ms=excluded.blocked_until_ms
    WHERE old.provider_revision<>excluded.provider_revision
        OR (old.observation->>'observedAtMs')::bigint<observed;
    IF FOUND AND deadline IS NOT NULL AND deadline<stamp_ms+900000 THEN
        UPDATE relay_hosted.web_catalog_schedule
        SET next_at=least(next_at,greatest(stamp+interval '1 minute',to_timestamp(deadline/1000.0)+interval '1 second'))
        WHERE (installation_id,source_id)=(iid,src);
    END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_included_quota(uuid,uuid,jsonb,jsonb,timestamptz) FROM PUBLIC;

-- Reuse the existing refresh lease, generation fence, owner projection,
-- authorized supply query and final claim. Do not alter account_only:
-- exhaustion alone cannot authorize a charge on a different source.
DO $migration$
DECLARE target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          ('relay_hosted.take_web_catalog_refresh(text,uuid[])'::regprocedure,
           $m$RETURN pick.binding||jsonb_build_object('lease',lease);$m$,
           $m$RETURN pick.binding||jsonb_build_object('lease',lease)||coalesce((
                SELECT jsonb_build_object('previous_quota',q.observation)
                FROM relay_hosted.source_grant_quota q
                WHERE (q.installation_id,q.connection_id,q.provider_revision)=
                    (iid,pick.source_id,(pick.binding->>'provider_revision')::bigint)
            ),'{}'::jsonb);$m$),
          ('relay_hosted.finish_web_catalog_refresh(text,uuid,text[],jsonb,jsonb)'::regprocedure,
           $m$IF funds IS NOT NULL THEN$m$,
           $m$IF funds ? 'subscription_quota' THEN
                PERFORM relay_hosted.record_included_quota(iid,job.source_id,live,funds->'subscription_quota',stamp);
                funds:=NULL;
            END IF;
            IF funds IS NOT NULL THEN$m$),
          ('relay_hosted.owner_source_model_observation(text,bytea,uuid,text)'::regprocedure,
           $m$'provider_balance',c.provider_balance,$m$,
           $m$'provider_balance',c.provider_balance,'subscription_quota',(
                SELECT q.observation FROM relay_hosted.source_grant_quota q
                WHERE (q.installation_id,q.connection_id,q.provider_revision)=(c.installation_id,c.source_id,c.provider_revision)
                  AND (q.observation->>'observedAtMs')::bigint>extract(epoch FROM statement_timestamp())*1000-900000
            ),$m$),
          ('relay_hosted.authorized_text_request_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)'::regprocedure,
           $m$AND (NOT relay_hosted.partner_item(s.id) OR ($m$,
           $m$AND (NOT relay_hosted.partner_item(s.id) OR (
                NOT EXISTS(SELECT FROM relay_hosted.source_grant_quota quota
                    JOIN relay_hosted.service_control control ON control.installation_id=quota.installation_id
                    WHERE control.qualification_scope_ref=(o).scope_id AND quota.connection_id=s.source_id
                      AND quota.provider_revision=s.provider_revision
                      AND quota.blocked_until_ms>extract(epoch FROM $3)*1000)
                AND $m$)
        ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected included quota contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
