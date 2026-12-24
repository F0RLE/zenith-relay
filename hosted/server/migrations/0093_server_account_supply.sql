-- Only migrate --workspace sets this port. A web session, an API provider
-- URL, a legacy account row or a transient qualification cannot opt in.
ALTER TABLE relay_hosted.installations
    ADD COLUMN account_supply_port integer CHECK (account_supply_port BETWEEN 1024 AND 65535),
    ADD COLUMN account_supply_store uuid;

CREATE FUNCTION relay_hosted.server_account_enabled(origin text, endpoint text) RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.installations h
        JOIN relay_hosted.service_control c ON c.installation_id=h.id
        WHERE h.public_origin=$1 AND c.runtime_enabled AND h.account_supply_port IS NOT NULL
          AND h.public_origin COLLATE "C" ~ '^https://[a-z0-9-]+(\.[a-z0-9-]+)+(:[0-9]+)?$'
          AND h.public_origin !~ '(\.localhost|[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)(:[0-9]+)?$'
          AND ($2 IS NULL OR $2='https://127.0.0.1:'||h.account_supply_port||'/v1')
    )
$$;

CREATE FUNCTION relay_hosted.account_endpoint_allowed(origin text, endpoint text) RETURNS boolean
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE WHEN $1 ~ '^https://localhost(:[0-9]+)?$'
        THEN $2 IS NULL OR $2 ~ '^http://127\.0\.0\.1:[0-9]+/v1$'
        ELSE relay_hosted.server_account_enabled($1,$2) END
$$;
REVOKE ALL ON FUNCTION relay_hosted.server_account_enabled(text,text),
    relay_hosted.account_endpoint_allowed(text,text) FROM PUBLIC;

-- A new/empty directory is not an operator withdrawal of the previous roster.
-- Persist the first encrypted inventory's opaque binding across disable/enable.
CREATE FUNCTION relay_hosted.bind_server_account_store(origin text, endpoint text, binding uuid)
    RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    UPDATE relay_hosted.installations h SET account_supply_store=binding
        WHERE h.public_origin=origin AND relay_hosted.server_account_enabled(origin,endpoint)
          AND (h.account_supply_store IS NULL OR h.account_supply_store=binding);
    RETURN FOUND;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.bind_server_account_store(text,text,uuid) FROM PUBLIC;

ALTER TABLE relay_hosted.text_inventory DROP CONSTRAINT text_inventory_check,
    ADD CONSTRAINT text_inventory_check CHECK (valid_until>checked_at AND
        CASE WHEN local_source IS NULL THEN valid_until<=checked_at+interval '24 hours'
        ELSE local_source=source_id AND wire_api='responses' AND NOT uses_proxy
            AND direct_ipv4 IS NULL AND proxy_ipv4 IS NULL
            AND base_url ~ '^https?://127\.0\.0\.1:[0-9]+/v1$' END);

-- A server account has no API vault slot. Its immutable source ID changes
-- with the grant, revision, model or endpoint. A colliding API connection
-- must never acquire that identity. Leave vault-backed sources unchanged.
CREATE FUNCTION relay_hosted.server_account_source(iid uuid, source uuid, endpoint text)
    RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.installations h
        WHERE h.id=$1 AND relay_hosted.server_account_enabled(h.public_origin,$3))
        AND NOT EXISTS(SELECT FROM relay_hosted.connection_secret_slots s WHERE s.connection_id=$2)
        AND NOT EXISTS(SELECT FROM relay_hosted.static_source_provisions p WHERE p.source_id=$2)
$$;
REVOKE ALL ON FUNCTION relay_hosted.server_account_source(uuid,uuid,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.text_source_matches(
    iid uuid, source uuid, provider_rev bigint, proxy_rev bigint, proxied boolean) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT coalesce((
        SELECT ($3,$4,$5)=(1,0,false)
           AND relay_hosted.server_account_source($1,$2,a.endpoint)
           AND EXISTS(SELECT FROM relay_hosted.local_account_supply s
               JOIN relay_hosted.text_inventory i ON (i.id,i.local_source)=(s.item,s.source_id)
               WHERE s.source_id=$2 AND i.base_url=a.endpoint AND i.model=a.model)
        FROM relay_hosted.local_account_sources a
        WHERE a.installation_id=$1 AND a.source_id=$2 AND a.endpoint LIKE 'https://%'
    ), EXISTS(SELECT FROM relay_hosted.connection_secret_slots s WHERE s.installation_id=$1
        AND s.connection_id=$2 AND s.purpose='provider' AND s.revision=$3 AND s.generation IS NOT NULL)
    AND coalesce((SELECT p.revision=$4 AND (p.generation IS NOT NULL)=$5 FROM relay_hosted.connection_secret_slots p
        WHERE p.installation_id=$1 AND p.connection_id=$2 AND p.purpose='proxy'),$4=0 AND NOT $5)
    AND NOT EXISTS(SELECT FROM relay_hosted.static_source_provisions r WHERE r.installation_id=$1
        AND r.source_id=$2 AND r.proxied<>$5))
$$;

-- Keep the audited publication, pricing, lease and one-shot send functions
-- shared. Replace only their old origin predicates in the pinned migrations.
-- Abort the migration rather than silently missing any expected predicate.
DO $migration$
DECLARE
    target regprocedure;
    definition text;
    revised text;
    legacy constant text := $q$origin ~ '^https://localhost(:[0-9]+)?$'$q$;
    denied constant text := $q$origin !~ '^https://localhost(:[0-9]+)?$'$q$;
    pair constant text := denied || $q$ OR endpoint !~ '^http://127\.0\.0\.1:[0-9]+/v1$'$q$;
    vault_check constant text := 'relay_hosted.text_source_matches(a.installation_id,a.source_id,1,0,false)';
    activation constant regprocedure := 'relay_hosted.activate_local_account_supply(text,bytea,uuid,uuid,text,text,jsonb,bigint)';
    registration constant regprocedure := 'relay_hosted.register_local_account_source(text,bytea,uuid,text,text,uuid,bigint)';
    consume constant regprocedure := 'relay_hosted.consume_local_account_send(text,uuid,uuid)';
BEGIN
    FOREACH target IN ARRAY ARRAY[
        activation, registration, consume,
        'relay_hosted.use_local_account_price(text,bytea,uuid,uuid,text,bigint,uuid,jsonb)'::regprocedure,
        'relay_hosted.activate_local_account_pool(text,bytea,text,text,jsonb)'::regprocedure,
        'relay_hosted.local_account_pool_models(text,bytea)'::regprocedure,
        'relay_hosted.refresh_local_account_supply(text,jsonb)'::regprocedure,
        'relay_hosted.refresh_local_account_supply(text,uuid[],uuid[])'::regprocedure,
        'relay_hosted.refresh_local_account_catalog(text,jsonb)'::regprocedure
    ] LOOP
        definition := pg_get_functiondef(target);
        IF target IN (activation,registration) THEN
            revised := replace(definition,pair,'NOT relay_hosted.account_endpoint_allowed(origin,endpoint)');
        ELSIF target=consume THEN
            revised := replace(definition,legacy,
                'relay_hosted.account_endpoint_allowed(origin,i.base_url)
                 AND EXISTS(SELECT FROM relay_hosted.text_inventory t
                     WHERE t.id=i.id AND t.local_source=supplier)');
        ELSE
            revised := replace(replace(definition,legacy,'relay_hosted.account_endpoint_allowed(origin,NULL)'),
                denied,'NOT relay_hosted.account_endpoint_allowed(origin,NULL)');
        END IF;
        IF revised=definition OR strpos(revised,legacy)>0 OR strpos(revised,denied)>0 THEN
            RAISE EXCEPTION 'unexpected account function: %',target;
        END IF;
        IF target=activation THEN
            IF strpos(revised,'JOIN relay_hosted.static_source_provisions p')=0
               OR strpos(revised,'AND NOT p.proxied')=0 OR strpos(revised,vault_check)=0 THEN
                RAISE EXCEPTION 'unexpected account activation contract';
            END IF;
            revised := replace(replace(revised,'JOIN relay_hosted.static_source_provisions p',
                'LEFT JOIN relay_hosted.static_source_provisions p'),'AND NOT p.proxied',
                'AND (NOT p.proxied OR p.source_id IS NULL)');
            revised := replace(revised,vault_check,
                'CASE WHEN a.endpoint LIKE ''https://%'' THEN
                    relay_hosted.server_account_source(a.installation_id,a.source_id,a.endpoint)
                 ELSE p.source_id IS NOT NULL AND '||vault_check||' END');
        END IF;
        EXECUTE revised;
    END LOOP;
END $migration$;
