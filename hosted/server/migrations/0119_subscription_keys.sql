-- A plan is explicitly approved, not inferred from a shared API endpoint.
-- Existing approvals and encrypted slots retain their original meaning.
ALTER TABLE relay_hosted.web_source_intakes ADD COLUMN plan_connector text
    CHECK (plan_connector IN ('kimi_code','minimax_plan') AND NOT proxied OR plan_connector IS NULL);
ALTER TABLE relay_hosted.source_grant_capacity ADD COLUMN plan_connector text
    CHECK (plan_connector IN ('kimi_code','minimax_plan') AND included OR plan_connector IS NULL);

-- Database-side boundary independent of the control process. Only the
-- registry in Core can grant a usable credential for one of these URLs.
CREATE FUNCTION relay_hosted.subscription_endpoint(plan text, url text) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE plan
        WHEN 'kimi_code' THEN url IN (
            'https://api.kimi.ai/coding/v1','https://api.kimi.com/coding/v1',
            'https://api.kimi.ai/coding/v1/messages','https://api.kimi.com/coding/v1/messages',
            'https://api.kimi.ai/coding/v1/chat/completions','https://api.kimi.com/coding/v1/chat/completions')
        WHEN 'minimax_plan' THEN url IN ('https://api.minimax.io/v1',
            'https://api.minimax.io/v1/chat/completions','https://api.minimax.io/anthropic/v1/messages')
        ELSE false END
$$;
REVOKE ALL ON FUNCTION relay_hosted.subscription_endpoint(text,text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.subscription_model(plan text, model text) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE plan
        WHEN 'kimi_code' THEN true
        WHEN 'minimax_plan' THEN lower(model COLLATE "C")<>'minimax-m4-highspeed'
        ELSE false END
$$;
REVOKE ALL ON FUNCTION relay_hosted.subscription_model(text,text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.approve_subscription_key(
    origin text, tag bytea, op uuid, name text, url text, declared text[], verifier bytea, mac bytea,
    plan text, target uuid, expected bigint) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; result text; prior relay_hosted.web_source_intakes;
BEGIN
    IF relay_hosted.subscription_endpoint(plan,url) IS NOT TRUE
        OR EXISTS(SELECT FROM unnest(declared) id WHERE relay_hosted.subscription_model(plan,id) IS NOT TRUE)
        OR (target IS NULL)<>(expected IS NULL)
        OR (target IS NOT NULL AND cardinality(declared) IS DISTINCT FROM 0)
        OR octet_length(verifier) IS DISTINCT FROM 32 OR octet_length(mac) IS DISTINCT FROM 32
        THEN RETURN 'invalid'; END IF;
    IF (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0));
    SELECT * INTO prior FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.operation_id)=(iid,op);
    IF FOUND AND (prior.plan_connector,prior.edit_target,prior.edit_revision)
        IS DISTINCT FROM (plan,target,expected) THEN RETURN 'conflict'; END IF;
    IF target IS NULL THEN
        result:=relay_hosted.approve_web_source(origin,tag,op,name,url,declared,false,verifier,mac);
    ELSE
        IF NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w
            WHERE (w.installation_id,w.source_id,w.endpoint,w.plan_connector)=(iid,target,url,plan)
                AND w.edit_target IS NULL AND w.committed_at IS NOT NULL AND NOT w.proxied)
            THEN RETURN 'conflict'; END IF;
        result:=relay_hosted.approve_web_source_edit(origin,tag,op,name,url,verifier,mac,target,expected,'keep');
    END IF;
    IF result='approved' AND prior.operation_id IS NULL THEN
        UPDATE relay_hosted.web_source_intakes w SET plan_connector=plan
            WHERE (w.installation_id,w.operation_id)=(iid,op);
    END IF;
    RETURN result;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.approve_subscription_key(
    text,bytea,uuid,text,text,text[],bytea,bytea,text,uuid,bigint) FROM PUBLIC;

CREATE FUNCTION relay_hosted.web_subscription_target(origin text, iid uuid, op uuid, verifier bytea)
    RETURNS TABLE(target uuid, endpoint text, plan text, payload_mac bytea)
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    SELECT coalesce(w.edit_target,a.source_id),w.endpoint,w.plan_connector,a.payload_mac
    FROM relay_hosted.web_source_access($1,$2,$3,$4) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=($2,$3)
    WHERE w.plan_connector IS NOT NULL AND NOT a.proxied
      AND (w.edit_target IS NULL OR (w.edit_route='keep' AND EXISTS (
        SELECT FROM relay_hosted.web_source_intakes saved
        WHERE (saved.installation_id,saved.source_id,saved.configuration_revision)=($2,w.edit_target,w.edit_revision)
          AND saved.endpoint=w.endpoint AND saved.plan_connector=w.plan_connector
          AND NOT saved.proxied AND saved.edit_target IS NULL AND saved.committed_at IS NOT NULL)))
$$;
REVOKE ALL ON FUNCTION relay_hosted.web_subscription_target(text,uuid,uuid,bytea) FROM PUBLIC;

-- Disjoint permits even on a shared host. The quote carries only the kind;
-- the owner may also see it when editing an existing connection.
DO $migration$
DECLARE target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          ('relay_hosted.web_grant_target(text,uuid,uuid,bytea)'::regprocedure,
           'WHERE NOT a.proxied','WHERE w.plan_connector IS NULL AND NOT a.proxied'),
          ('relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea)'::regprocedure,
           'SELECT a.*,','SELECT a.*, w.plan_connector IS NOT NULL OR'),
          ('relay_hosted.source_copy_route(uuid,uuid,text,boolean)'::regprocedure,
           'w.proxied<>$4 OR NOT relay_hosted.generation_address_matches',
           'w.proxied<>$4 OR (w.plan_connector IS NOT NULL AND w.endpoint<>$3) OR NOT relay_hosted.generation_address_matches'),
          ('relay_hosted.source_generation_view(uuid,uuid)'::regprocedure,
           'CROSS JOIN LATERAL relay_hosted.generation_addresses(s.endpoint) addr',
           $m$CROSS JOIN LATERAL relay_hosted.generation_addresses(s.endpoint) addr
            WHERE addr=s.endpoint OR NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity g
                WHERE (g.installation_id,g.connection_id)=(iid,target) AND g.plan_connector IS NOT NULL)$m$),
          ('relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)'::regprocedure,
           $m$'included_grant',coalesce(g.included,false),$m$,
           $m$'included_grant',coalesce(g.included,false),'plan_connector',g.plan_connector,$m$),
          ('relay_hosted.owner_source_configuration(text,bytea,uuid)'::regprocedure,
           $m$'route_editable',relay_hosted.web_source_route_editable(i.id,target))$m$,
           $m$'route_editable',relay_hosted.web_source_route_editable(i.id,target))
            || CASE WHEN w.plan_connector IS NULL THEN '{}'::jsonb
                ELSE jsonb_build_object('authorization','subscription_key','connector',w.plan_connector) END$m$)
        ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected subscription key contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;

ALTER TYPE relay_hosted.included_evidence ADD VALUE 'subscription_key';
ALTER TYPE relay_hosted.included_evidence ADD VALUE 'key_subscription_usage';
ALTER TYPE relay_hosted.included_evidence ADD VALUE 'key_plan_remains';
