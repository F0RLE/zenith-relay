CREATE TABLE relay_hosted.web_catalog_schedule (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations,
    source_id uuid NOT NULL,
    lease_id uuid UNIQUE,
    binding jsonb NOT NULL,
    claimed_at timestamptz NOT NULL,
    next_at timestamptz NOT NULL,
    PRIMARY KEY (installation_id,source_id)
);

-- Internal, secret-free binding. The caller locks service control and the vault
-- fence before reading it. Both claiming and finishing resolve the same route.
CREATE FUNCTION relay_hosted.catalog_refresh_routes(iid uuid,selected uuid[])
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
    WHERE w.installation_id=iid AND w.source_id=ANY(selected) AND w.committed_at IS NOT NULL
        AND w.proxied=(p.generation IS NOT NULL) AND NOT coalesce(v.paused,false)
        AND s.mode='qualification' AND s.restore_operation IS NULL AND q.expires_at>statement_timestamp()
$$;

CREATE FUNCTION relay_hosted.take_web_catalog_refresh(origin text,selected uuid[])
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; stamp timestamptz; pick record; lease uuid:=gen_random_uuid();
BEGIN
    IF origin NOT LIKE 'https://%' OR cardinality(selected) NOT BETWEEN 1 AND 128 THEN RETURN NULL; END IF;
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
    INSERT INTO relay_hosted.web_catalog_schedule(installation_id,source_id,lease_id,binding,claimed_at,next_at)
    VALUES(iid,pick.source_id,lease,pick.binding,stamp,stamp+interval '15 minutes')
    ON CONFLICT (installation_id,source_id) DO UPDATE SET lease_id=excluded.lease_id,
        binding=excluded.binding,claimed_at=excluded.claimed_at,next_at=excluded.next_at;
    RETURN pick.binding||jsonb_build_object('lease',lease);
END $$;

CREATE FUNCTION relay_hosted.finish_web_catalog_refresh(origin text,lease uuid,ids text[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; job relay_hosted.web_catalog_schedule; live jsonb; expiry timestamptz; stamp timestamptz;
BEGIN
    SELECT h.id INTO iid FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        WHERE h.public_origin=origin FOR UPDATE OF s;
    IF iid IS NULL THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    UPDATE relay_hosted.web_catalog_schedule c SET lease_id=NULL
        WHERE (c.installation_id,c.lease_id)=(iid,lease) RETURNING c.* INTO job;
    IF NOT FOUND OR ids IS NULL THEN RETURN false; END IF;
    stamp:=clock_timestamp();
    IF job.claimed_at+interval '45 seconds'<=stamp OR cardinality(ids)>128 OR coalesce(array_ndims(ids),1)<>1
        OR EXISTS(SELECT FROM unnest(ids) m WHERE m IS NULL OR m !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
        OR ids IS DISTINCT FROM ARRAY(SELECT DISTINCT m COLLATE "C" FROM unnest(ids) m ORDER BY 1)
        THEN RETURN false; END IF;
    SELECT r.binding INTO live FROM relay_hosted.catalog_refresh_routes(iid,ARRAY[job.source_id]) r;
    IF live IS DISTINCT FROM job.binding THEN RETURN false; END IF;
    SELECT q.expires_at INTO expiry FROM relay_hosted.configuration_revisions q WHERE q.id=(live->>'scope')::uuid;
    -- A check in progress or finished during our read may have newer evidence.
    IF expiry<=stamp OR EXISTS(SELECT FROM relay_hosted.web_model_checks w
        WHERE (w.installation_id,w.source_id,w.scope_id)=(iid,job.source_id,(live->>'scope')::uuid)
        AND w.started_at IS NOT NULL AND (w.finished_at>=job.claimed_at
            OR (w.finished_at IS NULL AND w.started_at+interval '2 minutes'>stamp))) THEN RETURN false; END IF;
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

REVOKE ALL ON FUNCTION relay_hosted.catalog_refresh_routes(uuid,uuid[]),
    relay_hosted.take_web_catalog_refresh(text,uuid[]),relay_hosted.finish_web_catalog_refresh(text,uuid,text[]) FROM PUBLIC;
