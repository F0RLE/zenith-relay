CREATE TABLE relay_hosted.owner_saved_proxies (
    installation_id uuid NOT NULL REFERENCES relay_hosted.vault_bindings(installation_id),
    id uuid NOT NULL,
    endpoint text NOT NULL CHECK (octet_length(endpoint)<=300 AND
        endpoint ~ '^https?://([a-z0-9._-]+|\[[a-f0-9:]+\]):[0-9]{1,5}$'),
    label text CHECK (char_length(label) BETWEEN 1 AND 80 AND label !~ '[[:cntrl:]]'),
    route_tag bytea NOT NULL CHECK (octet_length(route_tag)=32),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (installation_id,id),
    UNIQUE (installation_id,route_tag)
);

CREATE TABLE relay_hosted.owner_proxy_sources (
    installation_id uuid NOT NULL,
    source_id uuid NOT NULL,
    proxy_id uuid NOT NULL,
    PRIMARY KEY (installation_id,source_id),
    FOREIGN KEY (installation_id,source_id)
        REFERENCES relay_hosted.static_source_provisions(installation_id,source_id),
    FOREIGN KEY (installation_id,proxy_id)
        REFERENCES relay_hosted.owner_saved_proxies(installation_id,id) ON DELETE CASCADE
);

CREATE INDEX owner_proxy_sources_by_proxy ON relay_hosted.owner_proxy_sources(installation_id,proxy_id);

CREATE TABLE relay_hosted.owner_proxy_imports (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    operation_id uuid NOT NULL,
    session_tag bytea NOT NULL CHECK (octet_length(session_tag)=32),
    verifier_digest bytea NOT NULL CHECK (octet_length(verifier_digest)=32),
    payload_mac bytea NOT NULL CHECK (octet_length(payload_mac)=32),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (installation_id,operation_id)
);

CREATE FUNCTION relay_hosted.owner_proxies(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'id',p.id,'endpoint',p.endpoint,'label',p.label,'source_count',(
            SELECT count(*) FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.connection_secret_slots s
                ON (s.installation_id,s.connection_id,s.purpose)=(b.installation_id,b.source_id,'proxy')
            WHERE (b.installation_id,b.proxy_id)=(iid,p.id) AND s.generation IS NOT NULL
        )
    ) ORDER BY p.created_at,p.id),'[]'::jsonb))
    FROM relay_hosted.owner_saved_proxies p WHERE p.installation_id=iid);
END $$;

CREATE FUNCTION relay_hosted.approve_owner_proxy_import(origin text, tag bytea, op uuid,
    digest bytea, mac bytea) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; sess relay_hosted.admin_sessions; stamp timestamptz;
BEGIN
    IF origin NOT LIKE 'https://%' OR op='00000000-0000-0000-0000-000000000000'
        OR octet_length(digest)<>32 OR octet_length(mac)<>32 THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('owner-proxy-import:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    DELETE FROM relay_hosted.owner_proxy_imports WHERE installation_id=iid AND expires_at<=stamp;
    IF (SELECT count(*) FROM relay_hosted.owner_proxy_imports WHERE installation_id=iid)>=8
        THEN RETURN 'limit'; END IF;
    INSERT INTO relay_hosted.owner_proxy_imports(installation_id,operation_id,session_tag,verifier_digest,payload_mac,expires_at)
        VALUES(iid,op,tag,digest,mac,stamp+interval '1 minute')
        ON CONFLICT DO NOTHING;
    RETURN CASE WHEN FOUND THEN 'approved' ELSE 'conflict' END;
END $$;

CREATE FUNCTION relay_hosted.take_owner_proxy_import(origin text, iid uuid, op uuid, digest bytea) RETURNS bytea
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE tag bytea; mac bytea; sess relay_hosted.admin_sessions; stamp timestamptz;
BEGIN
    SELECT p.session_tag INTO tag FROM relay_hosted.owner_proxy_imports p
        JOIN relay_hosted.installations i ON i.id=p.installation_id AND i.public_origin=origin
        WHERE (p.installation_id,p.operation_id,p.verifier_digest)=(iid,op,digest)
            AND p.expires_at>clock_timestamp();
    IF NOT FOUND THEN RETURN NULL; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    DELETE FROM relay_hosted.owner_proxy_imports p
        WHERE (p.installation_id,p.operation_id,p.verifier_digest,p.session_tag)=(iid,op,digest,tag)
            AND p.expires_at>stamp RETURNING p.payload_mac INTO mac;
    RETURN mac;
END $$;

CREATE FUNCTION relay_hosted.change_owner_proxies(origin text, tag bytea, ids uuid[], name text) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; sess relay_hosted.admin_sessions; stamp timestamptz;
BEGIN
    IF cardinality(ids) IS NULL OR cardinality(ids) NOT BETWEEN 1 AND 1000
        OR array_ndims(ids)<>1 OR array_position(ids,NULL::uuid) IS NOT NULL
        OR (name IS NOT NULL AND (cardinality(ids)<>1 OR char_length(name)>80
            OR name<>btrim(name) OR name ~ '[[:cntrl:]]'))
        THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    -- Serialize deletion with both imports and source creation. Never detach a live route.
    PERFORM pg_advisory_xact_lock(98653249,1);
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    IF name IS NOT NULL THEN
        UPDATE relay_hosted.owner_saved_proxies SET label=nullif(name,'')
            WHERE (installation_id,id)=(iid,ids[1]);
        RETURN CASE WHEN FOUND THEN 'saved' ELSE 'missing' END;
    END IF;
    IF EXISTS(SELECT FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.connection_secret_slots s
        ON (s.installation_id,s.connection_id,s.purpose)=(b.installation_id,b.source_id,'proxy')
        WHERE b.installation_id=iid AND b.proxy_id=ANY(ids) AND s.generation IS NOT NULL)
        THEN RETURN 'in_use'; END IF;
    UPDATE relay_hosted.connection_secret_slots s SET revision=s.revision+1,generation=NULL,manifest_digest=NULL
        FROM relay_hosted.owner_saved_proxies p WHERE (p.installation_id,p.id)=(iid,s.connection_id)
        AND p.id=ANY(ids) AND s.installation_id=iid AND s.purpose='proxy' AND s.generation IS NOT NULL;
    DELETE FROM relay_hosted.owner_saved_proxies WHERE installation_id=iid AND id=ANY(ids);
    RETURN 'saved';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.owner_proxies(text,bytea),
    relay_hosted.approve_owner_proxy_import(text,bytea,uuid,bytea,bytea),
    relay_hosted.take_owner_proxy_import(text,uuid,uuid,bytea),
    relay_hosted.change_owner_proxies(text,bytea,uuid[],text) FROM PUBLIC;
