-- Only the local executor may call the link routines. Remote nodes never
-- receive a SQL role, a vault capability, or a text dispatch permit.
CREATE TABLE relay_hosted.worker_links (
    id uuid PRIMARY KEY,
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    epoch bigint NOT NULL,
    label text NOT NULL CHECK (length(label) BETWEEN 1 AND 48 AND label !~ '[[:cntrl:]]'),
    slots integer NOT NULL CHECK (slots BETWEEN 1 AND 32),
    revision bigint NOT NULL DEFAULT 1,
    enabled boolean NOT NULL DEFAULT true,
    ticket bytea CHECK (octet_length(ticket)=32),
    expires_at timestamptz NOT NULL,
    certificate bytea UNIQUE CHECK (octet_length(certificate)=32),
    connection uuid,
    last_seen timestamptz,
    stats jsonb,
    build bytea CHECK (octet_length(build)=32),
    requested_build bytea CHECK (octet_length(requested_build)=32),
    update_sent boolean NOT NULL DEFAULT false,
    CHECK (num_nonnulls(ticket,certificate)=1)
) WITH (fillfactor=70,autovacuum_vacuum_threshold=32);
REVOKE ALL ON relay_hosted.worker_links FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_workers(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF (relay_hosted.owner_passkey_session(origin,tag)).verifier IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object(
        'id',w.id,'label',w.label,'slots',w.slots,'revision',w.revision::text,'enabled',w.enabled,
        'pending',w.ticket IS NOT NULL,'online',coalesce(w.last_seen>statement_timestamp()-interval '10 seconds',false),
        'stats',CASE WHEN w.last_seen>statement_timestamp()-interval '10 seconds' THEN w.stats END,
        'build',encode(w.build,'hex'),'updating',w.requested_build IS NOT NULL)
        ORDER BY w.label,w.id),'[]'::jsonb)
        FROM relay_hosted.worker_links w JOIN relay_hosted.installations i ON i.id=w.installation_id
        WHERE i.public_origin=origin AND w.epoch=i.authorization_epoch
            AND (w.ticket IS NULL OR w.expires_at>statement_timestamp()));
END $$;

CREATE FUNCTION relay_hosted.change_worker(origin text, tag bytea, op uuid, node uuid, rev bigint,
    command text, name text, capacity integer, commitment bytea,
    proof bytea, proof_rev bigint, counter bigint, backup boolean, eligible boolean, deadline bigint)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; result text;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT i.id INTO iid FROM relay_hosted.installations i
        JOIN relay_hosted.service_control c ON c.installation_id=i.id
        WHERE i.public_origin=origin AND i.setup_state='claimed' AND c.restore_operation IS NULL
            AND ss.installation_epoch=i.authorization_epoch;
    IF iid IS NULL THEN RETURN 'denied'; END IF;
    IF command NOT IN ('add','pause','resume','resize','remove','update') OR command IS NULL
        OR node IS NULL OR op IS NULL OR rev IS NULL OR (command='add')<>(rev=0)
        OR (command IN ('add','update'))<>(commitment IS NOT NULL)
        OR octet_length(commitment)<>32 OR (command='add')<>(name IS NOT NULL)
        OR (command IN ('add','resize'))<>(capacity IS NOT NULL) OR capacity NOT BETWEEN 1 AND 32
        OR length(name) NOT BETWEEN 1 AND 48 OR name ~ '[[:cntrl:]]' THEN RETURN 'invalid'; END IF;
    IF proof IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT p.outcome INTO result FROM relay_hosted.confirm_owner_operation(
        ss,proof,proof_rev,counter,backup,eligible,deadline,'worker_'||command,op) p;
    IF result IS DISTINCT FROM 'verified' THEN RETURN result; END IF;
    IF command='add' THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('worker-links:'||iid::text,0));
        DELETE FROM relay_hosted.worker_links WHERE installation_id=iid
            AND (epoch<>ss.installation_epoch OR (ticket IS NOT NULL AND expires_at<=clock_timestamp()));
        IF (SELECT count(*) FROM relay_hosted.worker_links WHERE installation_id=iid)>=32
            THEN RETURN 'limit'; END IF;
        INSERT INTO relay_hosted.worker_links(id,installation_id,epoch,label,slots,ticket,expires_at)
            VALUES(node,iid,ss.installation_epoch,name,capacity,commitment,clock_timestamp()+interval '5 minutes')
            ON CONFLICT DO NOTHING;
    ELSIF command='remove' THEN
        DELETE FROM relay_hosted.worker_links WHERE id=node AND revision=rev
            AND installation_id=iid AND epoch=ss.installation_epoch;
    ELSE
        UPDATE relay_hosted.worker_links SET revision=revision+1,slots=coalesce(capacity,slots),
            enabled=CASE command WHEN 'pause' THEN false WHEN 'resume' THEN true ELSE enabled END,
            requested_build=CASE WHEN command='update' THEN commitment ELSE requested_build END,
            update_sent=CASE WHEN command='update' THEN false ELSE update_sent END
            WHERE id=node AND revision=rev AND installation_id=iid AND epoch=ss.installation_epoch
                AND certificate IS NOT NULL;
    END IF;
    RETURN CASE WHEN FOUND THEN 'applied' ELSE 'conflict' END;
END $$;

CREATE FUNCTION relay_hosted.open_worker_link(origin text, node uuid, fingerprint bytea,
    commitment bytea, link uuid, version_hash bytea) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF link IS NULL OR fingerprint IS NULL OR octet_length(fingerprint)<>32
        OR version_hash IS NULL OR octet_length(version_hash)<>32 THEN RETURN false; END IF;
    UPDATE relay_hosted.worker_links w SET ticket=NULL,certificate=fingerprint,connection=link,
        last_seen=clock_timestamp(),stats=NULL,build=version_hash,
        -- One attempt per owner command. On failure show the old build again;
        -- never strand a worker in an automatic restart loop.
        requested_build=CASE WHEN NOT w.update_sent AND w.requested_build<>version_hash THEN w.requested_build END,
        update_sent=false
    FROM relay_hosted.installations i JOIN relay_hosted.service_control c ON c.installation_id=i.id
    WHERE w.id=node AND w.installation_id=i.id AND w.epoch=i.authorization_epoch
        AND i.public_origin=origin AND i.setup_state='claimed' AND c.restore_operation IS NULL
        AND ((w.ticket=commitment AND w.expires_at>clock_timestamp()) OR
            (w.certificate=fingerprint AND w.last_seen<=clock_timestamp()-interval '10 seconds'));
    RETURN FOUND;
END $$;

CREATE FUNCTION relay_hosted.worker_pulse(origin text, node uuid, link uuid, sample jsonb) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE state relay_hosted.worker_links;
BEGIN
    IF sample IS NULL OR jsonb_typeof(sample)<>'object' OR octet_length(sample::text)>512
        OR (sample - ARRAY['active','streams','cpu','memory','network_bps','latency_ms','completed','failed','capacity'])<>'{}'
        OR EXISTS (SELECT FROM jsonb_each(sample) x WHERE x.value::text !~ '^[0-9]{1,20}$') THEN RETURN NULL; END IF;
    SELECT w.* INTO state FROM relay_hosted.worker_links w
    JOIN relay_hosted.installations i ON w.installation_id=i.id
    JOIN relay_hosted.service_control c ON c.installation_id=i.id
    WHERE w.id=node AND w.connection=link AND w.installation_id=i.id AND w.epoch=i.authorization_epoch
        AND i.public_origin=origin AND i.setup_state='claimed' AND c.restore_operation IS NULL
        AND w.last_seen>clock_timestamp()-interval '10 seconds';
    IF NOT FOUND THEN RETURN NULL; END IF;
    -- Read the fence on every poll; coalesce idle CPU/RTT fluctuations.
    IF state.stats IS NULL OR state.last_seen<=clock_timestamp()-interval '4 seconds'
        OR state.requested_build IS NOT NULL
        OR state.stats - ARRAY['cpu','memory','network_bps','latency_ms']
            IS DISTINCT FROM sample - ARRAY['cpu','memory','network_bps','latency_ms'] THEN
        UPDATE relay_hosted.worker_links w SET stats=sample,last_seen=clock_timestamp(),
            update_sent=w.requested_build IS NOT NULL AND sample->>'active'='0' AND sample->>'capacity'='0'
            WHERE w.id=node AND w.connection=link
            RETURNING w.* INTO state;
        IF NOT FOUND THEN RETURN NULL; END IF;
    END IF;
    RETURN jsonb_build_object('slots',state.slots,'enabled',state.enabled,
        'updating',state.requested_build IS NOT NULL,
        'update',CASE WHEN state.update_sent THEN encode(state.requested_build,'hex') END);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.owner_workers(text,bytea),
    relay_hosted.change_worker(text,bytea,uuid,uuid,bigint,text,text,integer,bytea,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.open_worker_link(text,uuid,bytea,bytea,uuid,bytea),
    relay_hosted.worker_pulse(text,uuid,uuid,jsonb) FROM PUBLIC;
