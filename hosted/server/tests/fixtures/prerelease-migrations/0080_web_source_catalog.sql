CREATE TABLE relay_hosted.web_source_catalogs (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations,
    source_id uuid NOT NULL,
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions,
    provider_revision bigint NOT NULL,
    proxy_revision bigint NOT NULL,
    uses_proxy boolean NOT NULL,
    source_revision bigint NOT NULL,
    authorization_epoch bigint NOT NULL,
    revision bigint NOT NULL CHECK (revision>0),
    models text[] NOT NULL CHECK (cardinality(models)<=128),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (installation_id,source_id)
);

CREATE FUNCTION relay_hosted.record_web_source_catalog(origin text,bound_profile jsonb,ids text[])
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w relay_hosted.web_model_checks; expiry timestamptz; stamp timestamptz; v relay_hosted.source_serving;
    provider_rev bigint; proxy_rev bigint; proxied boolean;
BEGIN
    IF cardinality(ids)>128 OR coalesce(array_ndims(ids),1)<>1
        OR EXISTS(SELECT FROM unnest(ids) m WHERE m IS NULL OR m !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
        OR ids IS DISTINCT FROM ARRAY(SELECT DISTINCT m COLLATE "C" FROM unnest(ids) m ORDER BY 1)
        THEN RETURN false; END IF;
    SELECT b.* INTO w FROM relay_hosted.web_model_checks b
    JOIN relay_hosted.installations h ON h.id=b.installation_id AND h.authorization_epoch=b.authorization_epoch
    JOIN relay_hosted.service_control s ON (s.installation_id,s.qualification_scope_ref)=(h.id,b.scope_id)
    WHERE h.public_origin=origin AND s.mode='qualification' AND s.restore_operation IS NULL
        AND h.owner_user_id=b.actor AND b.operation_id=(bound_profile->>'id')::uuid
        AND b.profile=bound_profile-'direct_ipv4' AND b.started_at IS NOT NULL AND b.finished_at IS NULL
    FOR UPDATE OF s;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT q.expires_at INTO expiry FROM relay_hosted.configuration_revisions q WHERE q.id=w.scope_id;
    SELECT * INTO v FROM relay_hosted.source_serving s WHERE (s.installation_id,s.source_id)=(w.installation_id,w.source_id);
    provider_rev:=(w.profile->>'provider_revision')::bigint;
    proxy_rev:=(w.profile->>'proxy_revision')::bigint;
    proxied:=(w.profile->>'uses_proxy')::boolean;
    stamp:=clock_timestamp();
    IF expiry<=stamp OR w.started_at+interval '2 minutes'<=stamp OR coalesce(v.paused,false)
        OR coalesce(v.revision,0)<>w.source_revision
        OR NOT relay_hosted.text_source_matches(w.installation_id,w.source_id,provider_rev,proxy_rev,proxied)
        OR NOT EXISTS(SELECT FROM relay_hosted.admin_credentials c WHERE c.passkey_id=w.confirmed_by_passkey_id
            AND c.user_id=w.actor AND c.revoked_at IS NULL FOR SHARE)
        OR NOT EXISTS(SELECT FROM relay_hosted.text_check_attempts j
            WHERE (j.id,j.scope_id,j.source_id)=(w.operation_id,w.scope_id,w.source_id)
            AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=coalesce(v.inventory_epoch,0)
            AND j.digest=sha256(convert_to(bound_profile::text,'UTF8'))) THEN RETURN false; END IF;
    INSERT INTO relay_hosted.web_source_catalogs AS old(installation_id,source_id,scope_id,provider_revision,
        proxy_revision,uses_proxy,source_revision,authorization_epoch,revision,models,expires_at)
    VALUES(w.installation_id,w.source_id,w.scope_id,provider_rev,proxy_rev,proxied,w.source_revision,
        w.authorization_epoch,1,ids,least(expiry,stamp+interval '1 hour'))
    ON CONFLICT (installation_id,source_id) DO UPDATE SET
        scope_id=excluded.scope_id,provider_revision=excluded.provider_revision,proxy_revision=excluded.proxy_revision,
        uses_proxy=excluded.uses_proxy,source_revision=excluded.source_revision,authorization_epoch=excluded.authorization_epoch,
        models=excluded.models,expires_at=excluded.expires_at,
        revision=old.revision+CASE WHEN (old.scope_id,old.provider_revision,old.proxy_revision,old.uses_proxy,
            old.source_revision,old.authorization_epoch,old.models) IS DISTINCT FROM (excluded.scope_id,
            excluded.provider_revision,excluded.proxy_revision,excluded.uses_proxy,excluded.source_revision,
            excluded.authorization_epoch,excluded.models) THEN 1 ELSE 0 END;
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_connections(origin text,tag bytea,after_id uuid,inventory_view text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid;
BEGIN
    IF inventory_view IS NULL OR inventory_view NOT IN ('all','api','trash')
        OR relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (SELECT jsonb_set(page,'{items}',(SELECT coalesce(jsonb_agg(item||jsonb_build_object('serving',serving)
        ||CASE WHEN w.source_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
            'label',w.label,'endpoint',w.endpoint,'declared_models',w.models) END
        ||coalesce(obs.observation,'{}'::jsonb) ORDER BY n),'[]'::jsonb)
        FROM jsonb_array_elements(page->'items') WITH ORDINALITY AS rows(item,n)
        CROSS JOIN LATERAL relay_hosted.source_serving_view(iid,(item->>'id')::uuid) AS v(serving)
        LEFT JOIN relay_hosted.web_source_intakes w
            ON (w.installation_id,w.source_id)=(iid,(item->>'id')::uuid) AND w.committed_at IS NOT NULL
        LEFT JOIN LATERAL (
            SELECT jsonb_build_object('observed_catalog',jsonb_build_object('models',c.models,'revision',c.revision::text)) AS observation
            FROM relay_hosted.web_source_catalogs c
            JOIN relay_hosted.installations h ON h.id=c.installation_id AND h.authorization_epoch=c.authorization_epoch
            JOIN relay_hosted.service_control s ON (s.installation_id,s.qualification_scope_ref)=(h.id,c.scope_id)
            WHERE (c.installation_id,c.source_id)=(w.installation_id,w.source_id)
                AND s.mode='qualification' AND s.restore_operation IS NULL AND c.expires_at>statement_timestamp()
                AND serving->>'state'='enabled' AND serving->>'revision'=c.source_revision::text
                AND relay_hosted.text_source_matches(iid,c.source_id,c.provider_revision,c.proxy_revision,c.uses_proxy)
        ) obs ON true))
        FROM relay_hosted.connection_page(iid,after_id,inventory_view) page);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.record_web_source_catalog(text,jsonb,text[]) FROM PUBLIC;
