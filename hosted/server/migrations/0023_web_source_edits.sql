ALTER TABLE relay_hosted.web_source_intakes
    ADD COLUMN configuration_revision bigint NOT NULL DEFAULT 0,
    ADD COLUMN edit_target uuid,
    ADD COLUMN edit_revision bigint,
    ADD COLUMN edit_route text;

CREATE FUNCTION relay_hosted.web_source_route_editable(iid uuid, target uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT NOT coalesce(relay_hosted.source_in_pool(s.qualification_scope_ref,target,coalesce(v.inventory_epoch,0)),false)
        AND NOT relay_hosted.text_source_in_flight(target) AND NOT relay_hosted.text_probe_in_flight(target)
    FROM relay_hosted.service_control s
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,target)
    WHERE s.installation_id=iid
$$;

CREATE FUNCTION relay_hosted.owner_source_configuration(origin text, tag bytea, target uuid) RETURNS jsonb
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    RETURN coalesce((SELECT jsonb_build_object('source_id',target,'revision',w.configuration_revision::text,
        'label',w.label,'endpoint',w.endpoint,'proxied',w.proxied,'proxy_id',p.proxy_id,
        'route_editable',relay_hosted.web_source_route_editable(i.id,target))
    FROM relay_hosted.installations i
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(i.id,target)
    JOIN relay_hosted.connection_secret_slots k ON (k.installation_id,k.connection_id,k.purpose)=(i.id,target,'provider')
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(i.id,target)
    LEFT JOIN relay_hosted.owner_proxy_sources p ON (p.installation_id,p.source_id)=(i.id,target)
    WHERE i.public_origin=origin AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
        AND k.generation IS NOT NULL AND v.action IS DISTINCT FROM 'trash'), '{}'::jsonb);
END $$;

CREATE FUNCTION relay_hosted.approve_web_source_edit(origin text, tag bytea, op uuid, name text, url text,
    verifier bytea, mac bytea, target uuid, expected bigint, route text) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid; result text;
BEGIN
    IF op='00000000-0000-0000-0000-000000000000' OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR route NOT IN ('keep','direct','proxy') THEN RETURN 'invalid'; END IF;
    IF (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0));
    IF NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.source_id,w.configuration_revision)=(iid,target,expected)
        AND w.committed_at IS NOT NULL AND w.edit_target IS NULL)
        OR EXISTS(SELECT FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.operation_id)=(iid,op)
        AND (w.edit_target,w.edit_revision,w.edit_route) IS DISTINCT FROM (target,expected,route))
        THEN RETURN 'conflict'; END IF;
    result:=relay_hosted.approve_web_source(origin,tag,op,name,url,ARRAY[]::text[],route='proxy',verifier,mac);
    IF result='approved' THEN
        UPDATE relay_hosted.web_source_intakes w SET edit_target=target,edit_revision=expected,edit_route=route
        WHERE (w.installation_id,w.operation_id)=(iid,op);
    END IF;
    RETURN result;
END $$;

CREATE FUNCTION relay_hosted.web_source_upload_plan(origin text, iid uuid, op uuid, verifier bytea)
    RETURNS TABLE(source_id uuid, proxied boolean, payload_mac bytea, edit_route text)
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT a.source_id,a.proxied,a.payload_mac,w.edit_route
    FROM relay_hosted.web_source_access($1,$2,$3,$4) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=($2,$3)
$$;

-- Holds the same source lock as dispatch and pool writes; secret writes and receipt commit in this transaction.
CREATE FUNCTION relay_hosted.prepare_web_source_edit(origin text, iid uuid, op uuid, verifier bytea, replace_key boolean)
    RETURNS TABLE(target uuid, provider_revision bigint)
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE permit relay_hosted.web_source_intakes; saved relay_hosted.web_source_intakes;
    key_revision bigint; stamp timestamptz;
BEGIN
    SELECT w.* INTO permit FROM relay_hosted.web_source_access(origin,iid,op,verifier) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=(iid,op);
    IF permit.edit_target IS NULL THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||permit.edit_target::text,0));
    SELECT w.* INTO saved FROM relay_hosted.web_source_intakes w
    WHERE (w.installation_id,w.source_id,w.configuration_revision)=(iid,permit.edit_target,permit.edit_revision)
    AND w.committed_at IS NOT NULL AND w.edit_target IS NULL;
    IF NOT FOUND OR EXISTS(SELECT FROM relay_hosted.source_serving v
        WHERE (v.installation_id,v.source_id)=(iid,permit.edit_target) AND v.action='trash') THEN RETURN; END IF;
    SELECT k.revision INTO key_revision FROM relay_hosted.connection_secret_slots k
    WHERE (k.installation_id,k.connection_id,k.purpose)=(iid,saved.source_id,'provider')
    AND k.generation IS NOT NULL FOR UPDATE;
    IF NOT FOUND OR (saved.endpoint<>permit.endpoint OR permit.edit_route<>'keep') AND NOT replace_key
        OR replace_key AND relay_hosted.web_source_route_editable(iid,saved.source_id) IS NOT TRUE THEN RETURN; END IF;
    stamp:=clock_timestamp();
    IF stamp>=permit.expires_at THEN RETURN; END IF;
    IF permit.edit_route<>'keep' THEN
        DELETE FROM relay_hosted.owner_proxy_sources p WHERE (p.installation_id,p.source_id)=(iid,saved.source_id);
        -- Route changes always advance the provider revision, so a newly assigned proxy cannot match an old route.
        DELETE FROM relay_hosted.connection_secret_slots p WHERE (p.installation_id,p.connection_id,p.purpose)=(iid,saved.source_id,'proxy');
    END IF;
    IF replace_key THEN
        DELETE FROM relay_hosted.web_catalog_schedule c WHERE (c.installation_id,c.source_id)=(iid,saved.source_id);
    END IF;
    UPDATE relay_hosted.web_source_intakes w SET label=permit.label, endpoint=permit.endpoint,
        models=CASE WHEN saved.endpoint=permit.endpoint THEN saved.models ELSE ARRAY[]::text[] END,
        proxied=CASE WHEN permit.edit_route='keep' THEN saved.proxied ELSE permit.proxied END,
        configuration_revision=saved.configuration_revision+1
        WHERE (w.installation_id,w.source_id)=(iid,saved.source_id);
    UPDATE relay_hosted.web_source_intakes w SET committed_at=stamp,session_tag=NULL,verifier_digest=NULL,payload_mac=NULL
        WHERE (w.installation_id,w.operation_id)=(iid,op);
    RETURN QUERY SELECT saved.source_id,key_revision;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.web_source_receipt(origin text, tag bytea, op uuid) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; receipt relay_hosted.web_source_intakes;
    stamp timestamptz;
BEGIN
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('web-source-intake:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    SELECT * INTO receipt FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.operation_id,w.actor)=(iid,op,sess.user_id);
    RETURN CASE WHEN receipt.committed_at IS NOT NULL THEN
            jsonb_build_object('state','saved','operation_id',op,'source_id',coalesce(receipt.edit_target,receipt.source_id))
        WHEN receipt.cancelled_at IS NOT NULL THEN jsonb_build_object('state','cancelled','operation_id',op)
        WHEN receipt.expires_at>stamp THEN jsonb_build_object('state','pending','operation_id',op)
        ELSE jsonb_build_object('state','not_saved','operation_id',op) END;
END $$;

CREATE FUNCTION relay_hosted.queue_web_catalog_refresh(origin text, tag bytea, target uuid) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; facts jsonb; stamp timestamptz;
BEGIN
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    stamp:=clock_timestamp();
    IF sess.verifier IS NULL OR sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    SELECT r.binding INTO facts FROM relay_hosted.catalog_refresh_routes(iid,ARRAY[target]) r;
    IF facts IS NULL THEN RETURN 'unavailable'; END IF;
    INSERT INTO relay_hosted.web_catalog_schedule AS existing(installation_id,source_id,binding,claimed_at,next_at)
    VALUES(iid,target,facts,'-infinity',stamp)
    ON CONFLICT (installation_id,source_id) DO UPDATE
        SET next_at=least(existing.next_at,greatest(stamp,existing.claimed_at+interval '1 minute'))
        WHERE existing.lease_id IS NULL OR existing.claimed_at+interval '45 seconds'<=stamp;
    RETURN 'queued';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.web_source_route_editable(uuid,uuid),
    relay_hosted.owner_source_configuration(text,bytea,uuid),
    relay_hosted.approve_web_source_edit(text,bytea,uuid,text,text,bytea,bytea,uuid,bigint,text),
    relay_hosted.web_source_upload_plan(text,uuid,uuid,bytea),
    relay_hosted.prepare_web_source_edit(text,uuid,uuid,bytea,boolean),
    relay_hosted.queue_web_catalog_refresh(text,bytea,uuid) FROM PUBLIC;
