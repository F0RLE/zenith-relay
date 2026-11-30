ALTER TABLE relay_hosted.web_source_catalogs
    ADD COLUMN observed_at timestamptz,
    ADD COLUMN changed_at timestamptz,
    ADD COLUMN added text[] NOT NULL DEFAULT '{}',
    ADD COLUMN removed text[] NOT NULL DEFAULT '{}';
ALTER TABLE relay_hosted.web_source_catalogs ALTER COLUMN observed_at SET DEFAULT clock_timestamp();
ALTER TABLE relay_hosted.web_catalog_schedule ADD COLUMN failed_at timestamptz;

CREATE FUNCTION relay_hosted.track_web_catalog_changes()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    NEW.observed_at:=clock_timestamp();
    IF (NEW.scope_id,NEW.provider_revision,NEW.proxy_revision,NEW.uses_proxy,NEW.authorization_epoch)
        IS DISTINCT FROM (OLD.scope_id,OLD.provider_revision,OLD.proxy_revision,OLD.uses_proxy,OLD.authorization_epoch) THEN
        NEW.changed_at:=NULL;
        NEW.added:='{}';
        NEW.removed:='{}';
    ELSIF NEW.models IS DISTINCT FROM OLD.models THEN
        NEW.changed_at:=NEW.observed_at;
        NEW.added:=ARRAY(SELECT m COLLATE "C" FROM unnest(NEW.models) m
            EXCEPT SELECT m FROM unnest(OLD.models) m ORDER BY 1);
        NEW.removed:=ARRAY(SELECT m COLLATE "C" FROM unnest(OLD.models) m
            EXCEPT SELECT m FROM unnest(NEW.models) m ORDER BY 1);
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER track_web_catalog_changes BEFORE UPDATE ON relay_hosted.web_source_catalogs
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.track_web_catalog_changes();
REVOKE ALL ON FUNCTION relay_hosted.track_web_catalog_changes() FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.catalog_refresh_routes(iid uuid,selected uuid[])
RETURNS TABLE(source_id uuid,binding jsonb) LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT w.source_id,jsonb_build_object('source',w.source_id,'endpoint',w.endpoint,
        'scope',q.id,'provider_revision',k.revision,'proxy_revision',coalesce(p.revision,0),
        'uses_proxy',p.generation IS NOT NULL,'source_revision',coalesce(v.revision,0),
        'authorization_epoch',h.authorization_epoch)
    FROM relay_hosted.web_source_intakes w
    JOIN relay_hosted.installations h ON h.id=w.installation_id
    JOIN relay_hosted.service_control s ON s.installation_id=h.id
    JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
    JOIN relay_hosted.connection_secret_slots k
        ON (k.installation_id,k.connection_id,k.purpose)=(iid,w.source_id,'provider') AND k.generation IS NOT NULL
    LEFT JOIN relay_hosted.connection_secret_slots p
        ON (p.installation_id,p.connection_id,p.purpose)=(iid,w.source_id,'proxy')
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,w.source_id)
    WHERE w.installation_id=iid AND (cardinality(selected)=0 OR w.source_id=ANY(selected))
        AND w.committed_at IS NOT NULL AND w.proxied=(p.generation IS NOT NULL) AND NOT coalesce(v.paused,false)
        AND s.mode='qualification' AND s.restore_operation IS NULL AND q.expires_at>statement_timestamp()
$$;

CREATE OR REPLACE FUNCTION relay_hosted.take_web_catalog_refresh(origin text,selected uuid[])
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; stamp timestamptz; pick record; lease uuid:=gen_random_uuid();
BEGIN
    IF origin NOT LIKE 'https://%' OR cardinality(selected)>128 THEN RETURN NULL; END IF;
    SELECT h.id INTO iid FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        WHERE h.public_origin=origin AND s.mode='qualification' AND s.restore_operation IS NULL FOR UPDATE OF s;
    IF iid IS NULL THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    stamp:=clock_timestamp();
    IF EXISTS(SELECT FROM relay_hosted.web_catalog_schedule c WHERE c.installation_id=iid
        AND c.lease_id IS NOT NULL AND c.claimed_at+interval '45 seconds'>stamp) THEN RETURN NULL; END IF;
    SELECT r.* INTO pick FROM relay_hosted.catalog_refresh_routes(iid,selected) r
    LEFT JOIN relay_hosted.web_catalog_schedule c ON (c.installation_id,c.source_id)=(iid,r.source_id)
    WHERE (c.next_at IS NULL OR c.next_at<=stamp) AND NOT relay_hosted.text_probe_in_flight(r.source_id)
    ORDER BY c.next_at NULLS FIRST,r.source_id LIMIT 1;
    IF NOT FOUND THEN RETURN NULL; END IF;
    INSERT INTO relay_hosted.web_catalog_schedule AS existing(installation_id,source_id,lease_id,binding,claimed_at,next_at)
    VALUES(iid,pick.source_id,lease,pick.binding,stamp,stamp+interval '15 minutes')
    ON CONFLICT (installation_id,source_id) DO UPDATE SET lease_id=excluded.lease_id,
        failed_at=CASE WHEN existing.binding=excluded.binding THEN existing.failed_at END,
        binding=excluded.binding,claimed_at=excluded.claimed_at,next_at=excluded.next_at;
    RETURN pick.binding||jsonb_build_object('lease',lease);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.finish_web_catalog_refresh(origin text,lease uuid,ids text[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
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
    IF job.claimed_at+interval '45 seconds'<=stamp OR cardinality(ids)>128 OR coalesce(array_ndims(ids),1)<>1
        OR EXISTS(SELECT FROM unnest(ids) m WHERE m IS NULL OR m !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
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
    UPDATE relay_hosted.web_catalog_schedule SET failed_at=CASE WHEN ids IS NULL THEN stamp END
        WHERE (installation_id,source_id)=(iid,job.source_id);
    IF ids IS NULL THEN RETURN false; END IF;
    INSERT INTO relay_hosted.web_source_catalogs AS old(installation_id,source_id,scope_id,provider_revision,
        proxy_revision,uses_proxy,source_revision,authorization_epoch,revision,models,expires_at)
    VALUES(iid,job.source_id,(live->>'scope')::uuid,(live->>'provider_revision')::bigint,
        (live->>'proxy_revision')::bigint,(live->>'uses_proxy')::boolean,(live->>'source_revision')::bigint,
        (live->>'authorization_epoch')::bigint,1,ids,least(expiry,stamp+interval '1 hour'))
    ON CONFLICT (installation_id,source_id) DO UPDATE SET
        scope_id=excluded.scope_id,provider_revision=excluded.provider_revision,proxy_revision=excluded.proxy_revision,
        uses_proxy=excluded.uses_proxy,source_revision=excluded.source_revision,authorization_epoch=excluded.authorization_epoch,
        models=excluded.models,expires_at=excluded.expires_at,
        revision=old.revision+CASE WHEN (old.scope_id,old.provider_revision,old.proxy_revision,old.uses_proxy,
            old.source_revision,old.authorization_epoch,old.models) IS DISTINCT FROM (excluded.scope_id,
            excluded.provider_revision,excluded.proxy_revision,excluded.uses_proxy,excluded.source_revision,
            excluded.authorization_epoch,excluded.models) THEN 1 ELSE 0 END;
    RETURN FOUND;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_connections(origin text,tag bytea,after_id uuid,inventory_view text)
RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid;
BEGIN
    IF inventory_view IS NULL OR inventory_view NOT IN ('all','api','trash')
        OR relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (SELECT jsonb_set(page,'{items}',(SELECT coalesce(jsonb_agg(item||jsonb_build_object('serving',serving)
        ||CASE WHEN w.source_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
            'label',w.label,'endpoint',w.endpoint,'declared_models',w.models) END
        ||CASE WHEN c.source_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('observed_catalog',jsonb_strip_nulls(
            jsonb_build_object('models',c.models,'revision',c.revision::text,
                'observed_at_ms',floor(extract(epoch FROM c.observed_at)*1000)::bigint,
                'changes',CASE WHEN c.changed_at IS NOT NULL THEN jsonb_build_object(
                    'at_ms',floor(extract(epoch FROM c.changed_at)*1000)::bigint,'added',c.added,'removed',c.removed) END))) END
        ||CASE WHEN j.failed_at IS NOT NULL THEN '{"catalog_refresh_failed":true}'::jsonb ELSE '{}'::jsonb END
        ORDER BY n),'[]'::jsonb)
        FROM jsonb_array_elements(page->'items') WITH ORDINALITY AS rows(item,n)
        CROSS JOIN LATERAL relay_hosted.source_serving_view(iid,(item->>'id')::uuid) AS v(serving)
        LEFT JOIN relay_hosted.web_source_intakes w
            ON (w.installation_id,w.source_id)=(iid,(item->>'id')::uuid) AND w.committed_at IS NOT NULL
        LEFT JOIN LATERAL relay_hosted.catalog_refresh_routes(iid,ARRAY[w.source_id]) r ON serving->>'state'='enabled'
        LEFT JOIN relay_hosted.web_source_catalogs c ON (c.installation_id,c.source_id)=(iid,r.source_id)
            AND c.expires_at>statement_timestamp()
            AND (c.scope_id,c.provider_revision,c.proxy_revision,c.uses_proxy,c.source_revision,c.authorization_epoch)
                =((r.binding->>'scope')::uuid,(r.binding->>'provider_revision')::bigint,(r.binding->>'proxy_revision')::bigint,
                    (r.binding->>'uses_proxy')::boolean,(r.binding->>'source_revision')::bigint,
                    (r.binding->>'authorization_epoch')::bigint)
        LEFT JOIN relay_hosted.web_catalog_schedule j ON (j.installation_id,j.source_id,j.binding)=(iid,r.source_id,r.binding)
            AND j.failed_at>coalesce(c.observed_at,'-infinity'::timestamptz)))
        FROM relay_hosted.connection_page(iid,after_id,inventory_view) page);
END $$;
