-- One bounded observation per saved web source. Advisory fields never enter
-- inventory, offers, prices, invoices or the revision used for model policy.
ALTER TABLE relay_hosted.web_source_catalogs
    ADD COLUMN observed_endpoint text,
    ADD COLUMN provider_balance jsonb,
    ADD COLUMN model_details jsonb NOT NULL DEFAULT '{}'::jsonb
        CHECK (jsonb_typeof(model_details)='object' AND pg_column_size(model_details)<=8388608);

CREATE FUNCTION relay_hosted.finish_web_catalog_refresh(origin text, lease uuid, ids text[], details jsonb, funds jsonb)
    RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid; job relay_hosted.web_catalog_schedule; live jsonb; expiry timestamptz; stamp timestamptz;
BEGIN
    SELECT h.id INTO iid FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        WHERE h.public_origin=origin FOR UPDATE OF s;
    IF iid IS NULL THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    UPDATE relay_hosted.web_catalog_schedule c SET lease_id=NULL
        WHERE (c.installation_id,c.lease_id)=(iid,lease) RETURNING c.* INTO job;
    IF NOT FOUND THEN RETURN false; END IF;
    stamp:=clock_timestamp();
    IF job.claimed_at+interval '45 seconds'<=stamp OR cardinality(ids)>(CASE WHEN job.binding->>'endpoint' IN (
            'https://router.huggingface.co/v1','https://router.huggingface.co/v1/chat/completions',
            'https://router.huggingface.co/v1/messages','https://openrouter.ai/api/v1',
            'https://openrouter.ai/api/v1/chat/completions','https://openrouter.ai/api/v1/messages')
            THEN 4096 ELSE 128 END) OR coalesce(array_ndims(ids),1)<>1
        OR EXISTS(SELECT FROM unnest(ids) m WHERE m IS NULL OR m COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
        OR (ids IS NOT NULL AND ids IS DISTINCT FROM
            ARRAY(SELECT DISTINCT m COLLATE "C" FROM unnest(ids) m ORDER BY 1))
        THEN RETURN false; END IF;
    SELECT r.binding INTO live FROM relay_hosted.catalog_refresh_routes(iid,ARRAY[job.source_id]) r;
    IF live IS DISTINCT FROM job.binding THEN RETURN false; END IF;
    SELECT q.expires_at INTO expiry FROM relay_hosted.configuration_revisions q WHERE q.id=(live->>'scope')::uuid;
    IF expiry<=stamp OR EXISTS(SELECT FROM relay_hosted.web_model_checks w
        WHERE (w.installation_id,w.source_id,w.scope_id)=(iid,job.source_id,(live->>'scope')::uuid)
        AND w.started_at IS NOT NULL AND (w.finished_at>=job.claimed_at
            OR (w.finished_at IS NULL AND w.started_at+interval '2 minutes'>stamp))) THEN RETURN false; END IF;
    IF jsonb_typeof(details) IS DISTINCT FROM 'object' OR pg_column_size(details)>8388608 THEN
        ids:=NULL;
    ELSIF EXISTS(SELECT key COLLATE "C" FROM jsonb_object_keys(details) key EXCEPT SELECT unnest(ids))
        OR EXISTS(SELECT FROM jsonb_each(details) e WHERE jsonb_typeof(e.value)<>'object'
            OR e.value - ARRAY['price','endpoints'] <> '{}'::jsonb) THEN
        ids:=NULL;
    END IF;
    UPDATE relay_hosted.web_catalog_schedule SET failed_at=CASE WHEN ids IS NULL THEN stamp END
        WHERE (installation_id,source_id)=(iid,job.source_id);
    IF ids IS NULL THEN RETURN false; END IF;
    -- No supplier labels, error strings or other unvalidated fields in the
    -- owner inventory. A missing or invalid auxiliary read is not a zero.
    IF funds IS NOT NULL THEN
        IF jsonb_typeof(funds)<>'object' OR pg_column_size(funds)>512 THEN
            funds:=NULL;
        ELSIF (funds - ARRAY['kind','currency','unlimited','remaining_micros','spent_micros'])<>'{}'::jsonb
            OR jsonb_typeof(funds->'unlimited') IS DISTINCT FROM 'boolean'
            OR EXISTS(SELECT FROM jsonb_each(funds) x WHERE x.key IN ('remaining_micros','spent_micros')
                AND (jsonb_typeof(x.value)<>'string' OR funds->>x.key !~ '^-?[0-9]{1,19}$'))
            OR (CASE
                WHEN live->>'endpoint' IN ('https://openrouter.ai/api/v1','https://openrouter.ai/api/v1/chat/completions',
                    'https://openrouter.ai/api/v1/messages') THEN
                    funds->>'kind'='key_quota' AND funds->>'currency'='USD' AND
                    CASE WHEN funds->>'unlimited'='true' THEN NOT funds ? 'remaining_micros'
                        ELSE funds ?| ARRAY['spent_micros','remaining_micros'] END
                WHEN live->>'endpoint' IN ('https://api.moonshot.ai/v1','https://api.moonshot.ai/v1/chat/completions',
                    'https://api.moonshot.ai/anthropic/v1/messages','https://api.moonshot.cn/v1',
                    'https://api.moonshot.cn/v1/chat/completions','https://api.moonshot.cn/anthropic/v1/messages') THEN
                    funds->>'kind'='wallet' AND funds->>'unlimited'='false'
                    AND funds->>'currency'=CASE WHEN live->>'endpoint' LIKE 'https://api.moonshot.cn/%' THEN 'CNY' ELSE 'USD' END
                    AND funds ? 'remaining_micros' AND NOT funds ? 'spent_micros'
                ELSE false END) IS NOT TRUE THEN
            funds:=NULL;
        END IF;
    END IF;
    INSERT INTO relay_hosted.web_source_catalogs AS old(installation_id,source_id,scope_id,provider_revision,
        proxy_revision,uses_proxy,source_revision,authorization_epoch,revision,models,expires_at,observed_endpoint,model_details,provider_balance)
    VALUES(iid,job.source_id,(live->>'scope')::uuid,(live->>'provider_revision')::bigint,
        (live->>'proxy_revision')::bigint,(live->>'uses_proxy')::boolean,(live->>'source_revision')::bigint,
        (live->>'authorization_epoch')::bigint,1,ids,least(expiry,stamp+interval '1 hour'),live->>'endpoint',details,funds)
    ON CONFLICT (installation_id,source_id) DO UPDATE SET
        scope_id=excluded.scope_id,provider_revision=excluded.provider_revision,proxy_revision=excluded.proxy_revision,
        uses_proxy=excluded.uses_proxy,source_revision=excluded.source_revision,authorization_epoch=excluded.authorization_epoch,
        models=excluded.models,expires_at=excluded.expires_at,observed_endpoint=excluded.observed_endpoint,
        provider_balance=excluded.provider_balance,
        model_details=CASE WHEN old.model_details=excluded.model_details THEN old.model_details ELSE excluded.model_details END,
        revision=old.revision+CASE WHEN (old.scope_id,old.provider_revision,old.proxy_revision,old.uses_proxy,
            old.source_revision,old.authorization_epoch,old.models) IS DISTINCT FROM (excluded.scope_id,
            excluded.provider_revision,excluded.proxy_revision,excluded.uses_proxy,excluded.source_revision,
            excluded.authorization_epoch,excluded.models) THEN 1 ELSE 0 END;
    RETURN FOUND;
END $$;

-- An older qualifier can complete its lease, but must not extend the lifetime
-- of fields it did not read. A failed read still keeps the entire old snapshot.
CREATE OR REPLACE FUNCTION relay_hosted.finish_web_catalog_refresh(origin text, lease uuid, ids text[])
    RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$ SELECT relay_hosted.finish_web_catalog_refresh($1,$2,$3,'{}'::jsonb,NULL) $$;

-- Reuse the owner-only page and its binding checks. Preserve pre-upgrade
-- inventories without presenting observations from another address.
DO $migration$
DECLARE
    original text := pg_get_functiondef('relay_hosted.owner_connections(text,bytea,uuid,text)'::regprocedure);
    fields constant text := $m$'models',c.models,'revision',c.revision::text$m$;
    gate constant text := $m$c.expires_at>statement_timestamp()$m$;
    catalog constant text := $m$ELSE jsonb_build_object('observed_catalog',jsonb_strip_nulls($m$;
BEGIN
    IF array_length(string_to_array(original,fields),1) IS DISTINCT FROM 2
        OR array_length(string_to_array(original,gate),1) IS DISTINCT FROM 2
        OR array_length(string_to_array(original,catalog),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected owner connection projection';
    END IF;
    -- Legacy clients validate each array against the 128-model policy limit.
    -- Do not truncate evidence into an apparently complete smaller inventory.
    original:=replace(original,catalog,$m$
        WHEN greatest(cardinality(c.models),cardinality(c.added),cardinality(c.removed))>128 THEN
            jsonb_build_object('catalog_summary',jsonb_strip_nulls(jsonb_build_object(
                'revision',c.revision::text,'model_count',cardinality(c.models),
                'observed_at_ms',floor(extract(epoch FROM c.observed_at)*1000)::bigint,
                'provider_balance',c.provider_balance))) $m$||catalog);
    EXECUTE replace(replace(original,fields,fields||$m$,'provider_balance',c.provider_balance$m$),
        gate,gate||$m$ AND (c.observed_endpoint IS NULL OR c.observed_endpoint=r.binding->>'endpoint')$m$);
END $migration$;

CREATE FUNCTION relay_hosted.owner_source_model_observation(origin text, tag bytea, target uuid, model_id text)
    RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE result jsonb;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    -- Empty is not a legal model ID. Only the single-source inventory
    -- endpoint requests the full bounded list; it never returns all prices.
    SELECT CASE WHEN model_id='' THEN jsonb_strip_nulls(jsonb_build_object(
        'models',c.models,'revision',c.revision::text,'provider_balance',c.provider_balance,
        'observed_at_ms',floor(extract(epoch FROM c.observed_at)*1000)::bigint,
        'expires_at_ms',floor(extract(epoch FROM c.expires_at)*1000)::bigint,
        'changes',CASE WHEN c.changed_at IS NOT NULL THEN jsonb_build_object(
            'at_ms',floor(extract(epoch FROM c.changed_at)*1000)::bigint,'added',c.added,'removed',c.removed) END))
    ELSE jsonb_build_object(
        'observedAtMs',floor(extract(epoch FROM c.observed_at)*1000)::bigint,
        'expiresAtMs',floor(extract(epoch FROM c.expires_at)*1000)::bigint,
        'details',coalesce(c.model_details->model_id,'{}'::jsonb)) END
    INTO result
    FROM relay_hosted.installations h
    CROSS JOIN LATERAL relay_hosted.catalog_refresh_routes(h.id,ARRAY[target]) r
    JOIN relay_hosted.web_source_catalogs c ON (c.installation_id,c.source_id)=(h.id,r.source_id)
    WHERE h.public_origin=origin AND c.observed_at IS NOT NULL AND c.observed_at<=statement_timestamp()
        AND c.expires_at>statement_timestamp() AND (model_id='' OR model_id COLLATE "C"=ANY(c.models))
        AND (c.observed_endpoint,c.scope_id,c.provider_revision,c.proxy_revision,c.uses_proxy,
             c.source_revision,c.authorization_epoch) =
            (r.binding->>'endpoint',(r.binding->>'scope')::uuid,(r.binding->>'provider_revision')::bigint,
             (r.binding->>'proxy_revision')::bigint,(r.binding->>'uses_proxy')::boolean,
             (r.binding->>'source_revision')::bigint,(r.binding->>'authorization_epoch')::bigint);
    RETURN coalesce(result,'{}'::jsonb);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.finish_web_catalog_refresh(text,uuid,text[],jsonb,jsonb),
    relay_hosted.owner_source_model_observation(text,bytea,uuid,text) FROM PUBLIC;
