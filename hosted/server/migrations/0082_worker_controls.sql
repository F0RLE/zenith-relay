-- Keep existing owner ceilings, including an explicit 32. Automatic nodes
-- negotiate a lower ceiling with the worker and adapt to current pressure.
ALTER TABLE relay_hosted.worker_links
    ADD COLUMN automatic boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT worker_auto_ceiling CHECK (NOT automatic OR slots=32);

CREATE OR REPLACE FUNCTION relay_hosted.owner_workers(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF (relay_hosted.owner_passkey_session(origin,tag)).verifier IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object(
        'id',w.id,'label',w.label,'slots',w.slots,'automatic',w.automatic,
        'revision',w.revision::text,'enabled',w.enabled,
        'pending',w.ticket IS NOT NULL,'online',coalesce(w.last_seen>statement_timestamp()-interval '10 seconds',false),
        'stats',CASE WHEN w.last_seen>statement_timestamp()-interval '10 seconds' THEN w.stats END,
        'build',encode(w.build,'hex'),'updating',w.requested_build IS NOT NULL)
        ORDER BY w.label,w.id),'[]'::jsonb)
        FROM relay_hosted.worker_links w JOIN relay_hosted.installations i ON i.id=w.installation_id
        WHERE i.public_origin=origin AND w.epoch=i.authorization_epoch
            AND (w.ticket IS NULL OR w.expires_at>statement_timestamp()));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_worker(origin text, tag bytea, op uuid, node uuid, rev bigint,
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
    IF command NOT IN ('add','pause','resume','resize','auto','rename','remove','update') OR command IS NULL
        OR node IS NULL OR op IS NULL OR rev IS NULL OR (command='add')<>(rev=0)
        OR (command IN ('add','update'))<>(commitment IS NOT NULL)
        OR octet_length(commitment)<>32 OR (command IN ('add','rename'))<>(name IS NOT NULL)
        OR (command='resize' AND capacity IS NULL)
        OR (command NOT IN ('add','resize') AND capacity IS NOT NULL) OR capacity NOT BETWEEN 1 AND 32
        OR length(name) NOT BETWEEN 1 AND 48 OR name<>btrim(name) OR name ~ '[[:cntrl:]]'
        THEN RETURN 'invalid'; END IF;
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
        INSERT INTO relay_hosted.worker_links(id,installation_id,epoch,label,slots,automatic,ticket,expires_at)
            VALUES(node,iid,ss.installation_epoch,name,coalesce(capacity,32),capacity IS NULL,
                commitment,clock_timestamp()+interval '5 minutes')
            ON CONFLICT DO NOTHING;
    ELSIF command='remove' THEN
        DELETE FROM relay_hosted.worker_links WHERE id=node AND revision=rev
            AND installation_id=iid AND epoch=ss.installation_epoch;
    ELSE
        UPDATE relay_hosted.worker_links SET revision=revision+1,
            label=coalesce(name,label),
            slots=CASE WHEN command='auto' THEN 32 ELSE coalesce(capacity,slots) END,
            automatic=CASE command WHEN 'auto' THEN true WHEN 'resize' THEN false ELSE automatic END,
            enabled=CASE command WHEN 'pause' THEN false WHEN 'resume' THEN true ELSE enabled END,
            requested_build=CASE WHEN command='update' THEN commitment ELSE requested_build END,
            update_sent=CASE WHEN command='update' THEN false ELSE update_sent END
            WHERE id=node AND revision=rev AND installation_id=iid AND epoch=ss.installation_epoch
                AND certificate IS NOT NULL;
    END IF;
    RETURN CASE WHEN FOUND THEN 'applied' ELSE 'conflict' END;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.worker_pulse(origin text, node uuid, link uuid, sample jsonb) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE state relay_hosted.worker_links;
    volatile_fields constant text[]:=ARRAY['cpu','memory','network_bps','rx_bps','tx_bps','uptime_s','latency_ms'];
BEGIN
    IF sample IS NULL OR jsonb_typeof(sample)<>'object' OR octet_length(sample::text)>768
        OR (sample - volatile_fields - ARRAY['active','streams','completed','failed','capacity',
            'max_slots','ram_mib','cores','version'])<>'{}'
        OR (sample ? 'version' AND (sample->'version')::text !~ '^"[0-9]{1,5}\.[0-9]{1,5}\.[0-9]{1,5}"$')
        OR EXISTS (SELECT FROM jsonb_each(sample - 'version') x WHERE x.value::text !~ '^[0-9]{1,20}$')
        THEN RETURN NULL; END IF;
    SELECT w.* INTO state FROM relay_hosted.worker_links w
    JOIN relay_hosted.installations i ON w.installation_id=i.id
    JOIN relay_hosted.service_control c ON c.installation_id=i.id
    WHERE w.id=node AND w.connection=link AND w.installation_id=i.id AND w.epoch=i.authorization_epoch
        AND i.public_origin=origin AND i.setup_state='claimed' AND c.restore_operation IS NULL
        AND w.last_seen>clock_timestamp()-interval '10 seconds';
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF state.stats IS NULL OR state.last_seen<=clock_timestamp()-interval '4 seconds'
        OR state.requested_build IS NOT NULL
        OR state.stats - volatile_fields IS DISTINCT FROM sample - volatile_fields THEN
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
