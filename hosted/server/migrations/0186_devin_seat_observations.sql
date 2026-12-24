-- Only the existing catalog lease may record a seat observation. Plan
-- metadata expires with the catalog, independently of hard quota deadlines.
ALTER TABLE relay_hosted.web_source_catalogs ADD COLUMN subscription_plan jsonb;

CREATE FUNCTION relay_hosted.valid_devin_plan(p jsonb) RETURNS boolean
    LANGUAGE plpgsql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF jsonb_typeof(p)<>'object' OR p='{}'::jsonb OR pg_column_size(p)>512 THEN RETURN false; END IF;
    IF p - ARRAY['tier','startsAtMs','endsAtMs'] <> '{}'::jsonb
        OR (p ? 'tier' AND (p->>'tier' IN ('pro','other')) IS NOT TRUE)
        OR EXISTS(SELECT FROM jsonb_each(p) x WHERE x.key<>'tier'
            AND (jsonb_typeof(x.value)<>'number' OR x.value::text !~ '^[1-9][0-9]{0,14}$'))
        THEN RETURN false; END IF;
    RETURN (greatest((p->>'startsAtMs')::bigint,(p->>'endsAtMs')::bigint)>253402300799999) IS NOT TRUE
        AND ((p->>'startsAtMs')::bigint>=(p->>'endsAtMs')::bigint) IS NOT TRUE;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.valid_devin_plan(jsonb) FROM PUBLIC;

-- Reuse the numeric, revision, TTL, retained-block and claim checks. A
-- percentage may guard a request but may not assert confirmed exhaustion.
DO $migration$
DECLARE
    meter regprocedure:='relay_hosted.record_included_quota(uuid,uuid,jsonb,jsonb,timestamptz)'::regprocedure;
    finish regprocedure:='relay_hosted.finish_web_catalog_refresh(text,uuid,text[],jsonb,jsonb)'::regprocedure;
    owner_read regprocedure:='relay_hosted.owner_source_model_observation(text,bytea,uuid,text)'::regprocedure;
    target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          (meter,'google boolean;', 'google boolean; devin boolean;'),
          (meter,'IF NOT google AND relay_hosted.subscription_endpoint',
           $m$devin:=plan IS NULL AND coalesce(live->>'endpoint','')=
        'https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage';
    IF NOT google AND NOT devin AND relay_hosted.subscription_endpoint$m$),
          (meter,'FOR w IN SELECT value FROM jsonb_array_elements(quota->''windows'') LOOP',
           $m$IF devin AND (jsonb_array_length(quota->'windows')>2 OR EXISTS(
        SELECT FROM jsonb_array_elements(quota->'windows') item
        GROUP BY item->>'periodSeconds' HAVING count(*)>1)) THEN RETURN; END IF;
    FOR w IN SELECT value FROM jsonb_array_elements(quota->'windows') LOOP$m$),
          (meter,'IF google THEN',
           $m$IF devin THEN
            IF w->>'model' IS NOT NULL OR w->>'unit' IS DISTINCT FROM 'basis_points'
                OR w->>'limit'<>'10000' OR (w->>'remaining')::numeric % 100 <> 0
                OR (CASE w->>'periodSeconds'
                    WHEN '86400' THEN w->'attribution' =
                        '{"origin":"provider_counter","funding":"included","bucket":"daily"}'::jsonb
                    WHEN '604800' THEN w->'attribution' =
                        '{"origin":"provider_counter","funding":"included","bucket":"weekly"}'::jsonb
                    ELSE false END) IS NOT TRUE
                THEN RETURN; END IF;
            IF (w->>'resetAtMs')::bigint > coalesce((w->>'retainedAtMs')::bigint,observed)
                    + ((w->>'periodSeconds')::bigint+3600)*1000 THEN RETURN; END IF;
        ELSIF google THEN$m$),
          (meter,'IF google OR plan=', 'IF google OR devin OR plan='),
          (finish,'DECLARE iid uuid;', 'DECLARE seat_plan jsonb; iid uuid;'),
          (finish,$m$IF funds ? 'subscription_quota' THEN$m$,
           $m$IF jsonb_typeof(funds)='object' AND funds ? 'subscription_plan' THEN
        IF live->>'endpoint'='https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage'
            AND (live->>'uses_proxy')::boolean IS FALSE
            AND EXISTS(SELECT FROM relay_hosted.source_grant_capacity g
                WHERE (g.installation_id,g.connection_id)=(iid,job.source_id)
                    AND g.included AND g.plan_connector IS NULL)
            AND relay_hosted.valid_devin_plan(funds->'subscription_plan') IS TRUE
            THEN seat_plan:=funds->'subscription_plan'; END IF;
        funds:=funds-'subscription_plan';
    END IF;
    IF funds ? 'subscription_quota' THEN$m$),
          (finish,'model_details,provider_balance)', 'model_details,provider_balance,subscription_plan)'),
          (finish,'details,funds)', 'details,funds,seat_plan)'),
          (finish,'provider_balance=excluded.provider_balance,',
           'provider_balance=excluded.provider_balance,subscription_plan=excluded.subscription_plan,'),
          (owner_read,$m$'subscription_quota',($m$,
           $m$'subscription_plan',c.subscription_plan,'subscription_quota',($m$)
        ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected seat observation contract: %, %',target,pattern;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
