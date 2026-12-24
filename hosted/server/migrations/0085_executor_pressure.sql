-- Ephemeral gauges, not accounting evidence. No sample history, source
-- request IDs or endpoint addresses. A restart cannot revive old capacity.
CREATE UNLOGGED TABLE relay_hosted.executor_pressure (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    epoch bigint NOT NULL,
    instance uuid NOT NULL,
    observed_at timestamptz NOT NULL,
    active integer NOT NULL,
    capacity integer NOT NULL,
    waiting integer NOT NULL,
    storage_mib bigint,
    proxies jsonb NOT NULL,
    PRIMARY KEY (installation_id,instance)
);

CREATE FUNCTION relay_hosted.executor_pulse(origin text, instance_id uuid, turns integer, slots integer,
    queued integer, storage bigint, routes jsonb) RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; auth_epoch bigint;
BEGIN
    SELECT i.id,i.authorization_epoch INTO iid,auth_epoch FROM relay_hosted.installations i
        JOIN relay_hosted.service_control c ON c.installation_id=i.id
        WHERE i.public_origin=origin AND i.setup_state='claimed' AND c.restore_operation IS NULL;
    IF iid IS NULL OR instance_id IS NULL OR coalesce(turns,-1) NOT BETWEEN 0 AND 1024
        OR coalesce(slots,-1) NOT BETWEEN 0 AND 1024 OR coalesce(queued,-1) NOT BETWEEN 0 AND 64
        OR storage NOT BETWEEN 0 AND 9007199254740991
        OR jsonb_typeof(routes) IS DISTINCT FROM 'object' OR octet_length(routes::text)>65536
        OR EXISTS (SELECT FROM jsonb_each(routes) r WHERE r.key !~ '^[0-9a-f]{64}$'
            OR jsonb_typeof(r.value)<>'object'
            OR r.value - ARRAY['connect_ms','tunnel_ms','tls_ms','up_bps','down_bps','capacity']<>'{}'
            OR EXISTS (SELECT FROM jsonb_each(r.value) n WHERE n.value::text !~ '^[0-9]{1,15}$'))
        THEN RETURN; END IF;
    DELETE FROM relay_hosted.executor_pressure WHERE installation_id=iid
        AND (epoch<>auth_epoch OR observed_at<clock_timestamp()-interval '30 seconds');
    IF (SELECT count(*) FROM relay_hosted.executor_pressure WHERE installation_id=iid AND instance<>instance_id)>=16
        THEN RETURN; END IF;
    INSERT INTO relay_hosted.executor_pressure VALUES
        (iid,auth_epoch,instance_id,clock_timestamp(),turns,slots,queued,storage,routes)
    ON CONFLICT (installation_id,instance) DO UPDATE SET observed_at=excluded.observed_at,
        epoch=excluded.epoch,active=excluded.active,capacity=excluded.capacity,waiting=excluded.waiting,
        storage_mib=excluded.storage_mib,proxies=excluded.proxies;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.executor_pulse(text,uuid,integer,integer,integer,bigint,jsonb) FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_executor_load(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF (relay_hosted.owner_passkey_session(origin,tag)).verifier IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT CASE WHEN count(*)>0 THEN jsonb_build_object(
        'active',sum(e.active),'capacity',sum(e.capacity),'waiting',sum(e.waiting),'storage_mib',min(e.storage_mib)) END
        FROM relay_hosted.executor_pressure e JOIN relay_hosted.installations i
            ON (i.id,i.authorization_epoch)=(e.installation_id,e.epoch)
        WHERE i.public_origin=origin AND e.observed_at>statement_timestamp()-interval '10 seconds');
END $$;
REVOKE ALL ON FUNCTION relay_hosted.owner_executor_load(text,bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.owner_proxies(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; auth_epoch bigint;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT id,authorization_epoch INTO STRICT iid,auth_epoch FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (WITH recent AS MATERIALIZED (
        SELECT DISTINCT ON (r.key) r.key,r.value FROM relay_hosted.executor_pressure e
        CROSS JOIN LATERAL jsonb_each(e.proxies) r
        WHERE e.installation_id=iid AND e.epoch=auth_epoch AND e.observed_at>statement_timestamp()-interval '10 seconds'
        ORDER BY r.key,e.observed_at DESC
    )
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'id',p.id,'endpoint',p.endpoint,'label',p.label,'source_count',(
            SELECT count(*) FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.connection_secret_slots s
                ON (s.installation_id,s.connection_id,s.purpose)=(b.installation_id,b.source_id,'proxy')
            WHERE (b.installation_id,b.proxy_id)=(iid,p.id) AND s.generation IS NOT NULL
        )
    ) || CASE WHEN m.value IS NOT NULL THEN jsonb_build_object('load',m.value||jsonb_build_object('active',
        (SELECT count(*) FROM relay_hosted.active_proxy_turns t WHERE t.route_tag=p.route_tag)))
        ELSE '{}'::jsonb END ORDER BY p.created_at,p.id),'[]'::jsonb))
    FROM relay_hosted.owner_saved_proxies p LEFT JOIN recent m ON m.key=encode(p.route_tag,'hex')
    WHERE p.installation_id=iid);
END $$;
