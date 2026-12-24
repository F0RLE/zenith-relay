-- Both entry points use the same authority, but only the proxy entry point
-- may claim an item with a proxy binding. Keep the old body private, even
-- on installations which granted execution before applying this migration.
ALTER FUNCTION relay_hosted.claim_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,
    bigint,bytea,integer,integer,uuid,bigint) RENAME TO claim_bound_text_candidate;
DO $$
DECLARE grantee_name name;
BEGIN
    FOR grantee_name IN
        SELECT r.rolname FROM pg_proc p CROSS JOIN LATERAL aclexplode(p.proacl) a
            JOIN pg_roles r ON r.oid=a.grantee
        WHERE p.pronamespace='relay_hosted'::regnamespace AND p.proname='claim_bound_text_candidate'
            AND a.grantee<>p.proowner
    LOOP
        EXECUTE format('REVOKE ALL ON FUNCTION relay_hosted.claim_bound_text_candidate(text,uuid,uuid,uuid,
            uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint) FROM %I',grantee_name);
    END LOOP;
END $$;
CREATE FUNCTION relay_hosted.claim_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF NOT EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=inventory AND NOT i.uses_proxy)
        THEN RETURN 'denied'; END IF;
    RETURN relay_hosted.claim_bound_text_candidate(origin,rid,aid,space,kid,src,model,auth_rev,tariff_rev,
        bound,tag,input_cap,output_cap,inventory,purchase_rev);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.claim_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,
    bigint,bytea,integer,integer,uuid,bigint) FROM PUBLIC;

-- Short non-generation operations own capacity too. Unlike a paid turn,
-- they need no settlement row. A lost release expires after the IO deadline.
CREATE UNLOGGED TABLE relay_hosted.proxy_io (
    lease uuid PRIMARY KEY,
    route_tag bytea NOT NULL CHECK(octet_length(route_tag)=32),
    item uuid,
    expires_at timestamptz NOT NULL
);
CREATE INDEX proxy_io_active ON relay_hosted.proxy_io(route_tag,expires_at);
CREATE INDEX proxy_io_expiry ON relay_hosted.proxy_io(expires_at);

CREATE FUNCTION relay_hosted.proxy_capacity(origin text, proxy_tag bytea, inventory uuid,
    shared_limit integer, path_limit integer) RETURNS integer
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
DECLARE occupied integer; same_path integer; recent integer;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR octet_length(proxy_tag) IS DISTINCT FROM 32
        OR coalesce(shared_limit,0) NOT BETWEEN 1 AND 128 OR coalesce(path_limit,0) NOT BETWEEN 1 AND 128
        THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-proxy:'||encode(proxy_tag,'hex'),0));
    -- A long-running stream counts as active, but does not freeze the old window.
    SELECT min((e.proxies->encode(proxy_tag,'hex')->>'capacity')::bigint) INTO recent
        FROM relay_hosted.executor_pressure e JOIN relay_hosted.installations h
            ON (h.id,h.authorization_epoch)=(e.installation_id,e.epoch)
        WHERE h.public_origin=origin AND e.observed_at>clock_timestamp()-interval '10 seconds'
            AND (e.proxies->encode(proxy_tag,'hex')->>'capacity')::bigint BETWEEN 1 AND 128;
    SELECT count(*),count(*) FILTER(WHERE (i.base_url,i.direct_ipv4) IS NOT DISTINCT FROM (dest.base_url,dest.direct_ipv4))
        INTO occupied,same_path FROM (
            SELECT t.item FROM relay_hosted.active_proxy_turns t WHERE t.route_tag=proxy_tag
            UNION ALL
            SELECT t.item FROM relay_hosted.proxy_io t WHERE t.route_tag=proxy_tag AND t.expires_at>clock_timestamp()
        ) active LEFT JOIN relay_hosted.text_inventory i ON i.id=active.item
        LEFT JOIN relay_hosted.text_inventory dest ON dest.id=inventory;
    IF occupied>=least(shared_limit,recent) OR same_path>=path_limit THEN RETURN NULL; END IF;
    RETURN occupied;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.proxy_capacity(text,bytea,uuid,integer,integer) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.claim_proxied_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint, proxy_tag bytea, shared_limit integer, path_limit integer,
    proxy_pin inet) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE occupied integer; result text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR octet_length(proxy_tag) IS DISTINCT FROM 32
        OR coalesce(shared_limit,0) NOT BETWEEN 1 AND 128 OR coalesce(path_limit,0) NOT BETWEEN 1 AND 128
        OR NOT EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=inventory AND i.source_id=src
            AND i.uses_proxy AND i.proxy_ipv4 IS NOT DISTINCT FROM proxy_pin)
        OR EXISTS(SELECT FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.owner_saved_proxies p
            ON (p.installation_id,p.id)=(b.installation_id,b.proxy_id)
            WHERE b.source_id=src AND p.route_tag<>proxy_tag)
        THEN RETURN 'denied'; END IF;
    occupied:=relay_hosted.proxy_capacity(origin,proxy_tag,inventory,shared_limit,path_limit);
    IF occupied IS NULL THEN RETURN 'busy'; END IF;
    result:=relay_hosted.claim_bound_text_candidate(origin,rid,aid,space,kid,src,model,auth_rev,tariff_rev,
        bound,tag,input_cap,output_cap,inventory,purchase_rev);
    IF result IS DISTINCT FROM 'claimed' THEN RETURN result; END IF;
    INSERT INTO relay_hosted.active_proxy_turns VALUES (rid,proxy_tag,inventory,shared_limit);
    RETURN 'claimed:'||(occupied+1)::text;
END $$;

CREATE FUNCTION relay_hosted.begin_proxy_io(origin text, src uuid, inventory uuid, probe uuid,
    proxy_tag bytea, proxy_pin inet, shared_limit integer, path_limit integer) RETURNS uuid
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE result uuid:=gen_random_uuid(); iid uuid;
BEGIN
    SELECT h.id INTO iid FROM relay_hosted.installations h JOIN relay_hosted.service_control c
        ON c.installation_id=h.id WHERE h.public_origin=origin AND c.restore_operation IS NULL;
    IF iid IS NULL OR src IS NULL THEN RETURN NULL; END IF;
    IF probe IS NOT NULL THEN
        SELECT j.item INTO inventory FROM relay_hosted.source_probe_jobs j
            WHERE j.installation_id=iid AND j.lease=probe AND j.due_at>clock_timestamp();
        IF NOT FOUND THEN RETURN NULL; END IF;
    END IF;
    IF inventory IS NOT NULL AND NOT EXISTS(SELECT FROM relay_hosted.text_inventory i
        WHERE i.id=inventory AND i.source_id=src AND i.uses_proxy AND i.proxy_ipv4 IS NOT DISTINCT FROM proxy_pin)
        THEN RETURN NULL; END IF;
    IF EXISTS(SELECT FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.owner_saved_proxies p
        ON (p.installation_id,p.id)=(b.installation_id,b.proxy_id)
        WHERE b.installation_id=iid AND b.source_id=src AND p.route_tag<>proxy_tag) THEN RETURN NULL; END IF;
    IF relay_hosted.proxy_capacity(origin,proxy_tag,inventory,shared_limit,path_limit) IS NULL THEN RETURN NULL; END IF;
    DELETE FROM relay_hosted.proxy_io WHERE expires_at<=clock_timestamp();
    INSERT INTO relay_hosted.proxy_io VALUES(result,proxy_tag,inventory,clock_timestamp()+interval '90 seconds');
    RETURN result;
END $$;
CREATE FUNCTION relay_hosted.finish_proxy_io(token uuid) RETURNS void
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$ DELETE FROM relay_hosted.proxy_io WHERE lease=token $$;
REVOKE ALL ON FUNCTION relay_hosted.begin_proxy_io(text,uuid,uuid,uuid,bytea,inet,integer,integer),
    relay_hosted.finish_proxy_io(uuid) FROM PUBLIC;

-- Report the same conservative window and active work used by admission.
CREATE OR REPLACE FUNCTION relay_hosted.owner_proxies(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; auth_epoch bigint;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT id,authorization_epoch INTO STRICT iid,auth_epoch FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (WITH recent AS MATERIALIZED (
        SELECT DISTINCT ON (r.key) r.key,r.value,
            min((r.value->>'capacity')::bigint) OVER (PARTITION BY r.key) AS capacity
        FROM relay_hosted.executor_pressure e CROSS JOIN LATERAL jsonb_each(e.proxies) r
        WHERE e.installation_id=iid AND e.epoch=auth_epoch AND e.observed_at>statement_timestamp()-interval '10 seconds'
            AND (r.value->>'capacity')::bigint BETWEEN 1 AND 128
        ORDER BY r.key,e.observed_at DESC
    )
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'id',p.id,'endpoint',p.endpoint,'label',p.label,'source_count',(
            SELECT count(*) FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.connection_secret_slots s
                ON (s.installation_id,s.connection_id,s.purpose)=(b.installation_id,b.source_id,'proxy')
            WHERE (b.installation_id,b.proxy_id)=(iid,p.id) AND s.generation IS NOT NULL
        )
    ) || CASE WHEN m.value IS NOT NULL THEN jsonb_build_object('load',m.value||jsonb_build_object(
        'capacity',m.capacity,'active',
        (SELECT count(*) FROM relay_hosted.active_proxy_turns t WHERE t.route_tag=p.route_tag)
        +(SELECT count(*) FROM relay_hosted.proxy_io t WHERE t.route_tag=p.route_tag AND t.expires_at>statement_timestamp())))
        ELSE '{}'::jsonb END ORDER BY p.created_at,p.id),'[]'::jsonb))
    FROM relay_hosted.owner_saved_proxies p LEFT JOIN recent m ON m.key=encode(p.route_tag,'hex')
    WHERE p.installation_id=iid);
END $$;
