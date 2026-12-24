-- Native Images are a per-result product. The controller rotates the actual
-- accounts in the shared image lane; the worker sees only a model/price pool.
-- Staging an immutable price never starts a lease or makes a provider call.
CREATE TABLE relay_hosted.account_image_pools (
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions(id),
    source_id uuid NOT NULL REFERENCES relay_hosted.local_account_sources(source_id),
    price_micro_usd bigint NOT NULL CHECK (price_micro_usd BETWEEN 1 AND 1000000000),
    configured boolean NOT NULL DEFAULT false,
    ready_until timestamptz NOT NULL DEFAULT '-infinity',
    PRIMARY KEY(scope_id,source_id)
);
REVOKE ALL ON relay_hosted.account_image_pools FROM PUBLIC;
ALTER TABLE relay_hosted.image_generation_offers
    ADD COLUMN account_pool boolean NOT NULL DEFAULT false,
    DROP CONSTRAINT image_generation_offers_purchase_bound_micro_usd_check,
    DROP CONSTRAINT image_generation_offers_check2,
    ADD CONSTRAINT image_purchase_bound CHECK (CASE WHEN account_pool THEN
        purchase_bound_micro_usd=0 AND NOT uses_proxy AND proxy_revision=0 AND direct_ipv4 IS NULL
        ELSE purchase_bound_micro_usd>0 END),
    ADD CONSTRAINT image_offer_lifetime CHECK (valid_until>checked_at AND
        (account_pool OR valid_until<=checked_at+interval '24 hours'));

CREATE FUNCTION relay_hosted.stage_account_images(origin text, tag bytea, supplier uuid,
    requested text, endpoint text, sale bigint) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; scope uuid; expiry timestamptz;
    rev bigint; stamp timestamptz; variant record; offer uuid;
BEGIN
    IF NOT relay_hosted.account_endpoint_allowed(origin,endpoint)
        OR sale NOT BETWEEN 1 AND 1000000000 OR supplier='00000000-0000-0000-0000-000000000000'
        OR requested COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$' THEN RETURN false; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN false; END IF;
    SELECT h.id,q.id,q.expires_at INTO iid,scope,expiry FROM relay_hosted.installations h
        JOIN relay_hosted.service_control c ON c.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=c.qualification_scope_ref
        WHERE h.public_origin=origin AND c.mode='qualification' FOR SHARE OF c,q;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(relay_hosted.text_supply_lock_key(scope,requested));
    PERFORM pg_advisory_xact_lock(hashtextextended('image-publication:'||scope::text||':'||requested,0));
    stamp:=clock_timestamp();
    IF expiry<=stamp THEN RETURN false; END IF;
    IF EXISTS(SELECT FROM relay_hosted.account_image_pools p JOIN relay_hosted.local_account_sources s USING(source_id)
        WHERE (p.scope_id,s.installation_id,s.source_id,s.model,s.endpoint,p.price_micro_usd)
            =(scope,iid,supplier,requested,$5,sale)) THEN RETURN true; END IF;
    INSERT INTO relay_hosted.local_account_sources(installation_id,source_id,model,endpoint)
        SELECT iid,supplier,requested,$5 WHERE NOT EXISTS(
            SELECT FROM relay_hosted.connection_secret_slots k WHERE k.connection_id=supplier)
        AND NOT EXISTS(SELECT FROM relay_hosted.static_source_provisions r WHERE r.source_id=supplier)
        ON CONFLICT DO NOTHING;
    -- A saved rate can be explicitly re-enabled in a replacement scope.
    -- Reuse only the identical image source, never a text or API source.
    IF NOT FOUND AND NOT EXISTS (
        SELECT FROM relay_hosted.local_account_sources s
        JOIN relay_hosted.account_image_pools p USING(source_id)
        WHERE (s.installation_id,s.source_id,s.model,s.endpoint,p.price_micro_usd)
            =(iid,supplier,requested,$5,sale)
    ) THEN RETURN false; END IF;
    INSERT INTO relay_hosted.account_image_pools(scope_id,source_id,price_micro_usd) VALUES(scope,supplier,sale);
    SELECT coalesce(max(o.revision),0) INTO rev FROM relay_hosted.text_offers o
        WHERE (o.scope_id,o.model)=(scope,requested);
    FOR variant IN SELECT * FROM (VALUES ('square',1024,1024),('landscape',1536,1024),
        ('portrait',1024,1536),('square_2k',2048,2048)) d(preset,width,height)
        CROSS JOIN (VALUES ('generate'),('edit')) t(action)
    LOOP
        rev:=rev+1;
        offer:=gen_random_uuid();
        INSERT INTO relay_hosted.text_offers(id,scope_id,source_id,provider_revision,base_url,model,revision,
            max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s)
            VALUES(offer,scope,supplier,1,endpoint,requested,rev,8000,1,1,0,0,0,0,180);
        INSERT INTO relay_hosted.image_generation_offers(offer_id,price_micro_usd,purchase_bound_micro_usd,
            proxy_revision,uses_proxy,inventory_epoch,checked_at,valid_until,action,preset,width,height,account_pool)
            VALUES(offer,sale,0,0,false,0,stamp,expiry,variant.action,variant.preset,variant.width,variant.height,true);
    END LOOP;
    RETURN true;
END $$;

-- A heartbeat cannot create a grant or a tariff. A temporarily unavailable
-- configured pool must not silently become a paid provider request.
CREATE FUNCTION relay_hosted.refresh_account_images(origin text, configured_ids uuid[], ready_ids uuid[])
    RETURNS void LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    UPDATE relay_hosted.account_image_pools p SET configured=p.source_id=ANY($2),
        ready_until=CASE WHEN p.source_id=ANY($2) AND p.source_id=ANY($3)
            THEN statement_timestamp()+interval '15 seconds' ELSE '-infinity'::timestamptz END
    FROM relay_hosted.installations h JOIN relay_hosted.service_control c ON c.installation_id=h.id
    WHERE h.public_origin=$1 AND p.scope_id=c.qualification_scope_ref
        AND relay_hosted.account_endpoint_allowed($1,NULL) AND (p.configured OR p.source_id=ANY($2))
$$;

-- Keep the previous provider qualification, purchase and freshness rules.
-- Filter out private pool rows BEFORE ranking provider revisions.
ALTER FUNCTION relay_hosted.live_image_offers(text,timestamptz) RENAME TO live_paid_image_offers;
DO $migration$
DECLARE original text; revised text;
BEGIN
    original:=pg_get_functiondef('relay_hosted.live_paid_image_offers(text,timestamptz)'::regprocedure);
    revised:=replace(original,'WHERE o.scope_id=s.qualification_scope_ref ORDER BY',
        'WHERE NOT f.account_pool AND o.scope_id=s.qualification_scope_ref ORDER BY');
    IF revised=original THEN RAISE EXCEPTION 'unexpected paid image contract'; END IF;
    EXECUTE revised;
END $migration$;
CREATE FUNCTION relay_hosted.live_image_offers(origin text, stamp timestamptz)
    RETURNS SETOF relay_hosted.image_generation_offers LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH pools AS MATERIALIZED (
        SELECT p.*,s.model,s.endpoint,h.id AS installation_id FROM relay_hosted.account_image_pools p
        JOIN relay_hosted.service_control c ON c.qualification_scope_ref=p.scope_id
        JOIN relay_hosted.installations h ON h.id=c.installation_id
        JOIN relay_hosted.local_account_sources s ON (s.source_id,s.installation_id)=(p.source_id,h.id)
        WHERE h.public_origin=$1 AND p.configured AND c.mode='qualification'
    )
    SELECT a.* FROM relay_hosted.live_paid_image_offers($1,$2) a
        JOIN relay_hosted.text_offers o ON o.id=a.offer_id
        WHERE $1 ~ '^https?://(localhost|127\.[0-9]+\.[0-9]+\.[0-9]+|\[::1\])(:[0-9]+)?/?$'
            AND NOT EXISTS(SELECT FROM pools p WHERE p.model=o.model)
    UNION ALL
    SELECT a.* FROM pools p
        JOIN relay_hosted.text_offers o ON (o.scope_id,o.model,o.source_id,o.base_url)=(p.scope_id,p.model,p.source_id,p.endpoint)
        JOIN relay_hosted.image_generation_offers a ON a.offer_id=o.id
        WHERE a.account_pool AND a.price_micro_usd=p.price_micro_usd AND a.checked_at<=$2
            AND a.valid_until>$2 AND p.ready_until>$2 AND relay_hosted.account_endpoint_allowed($1,p.endpoint)
            AND relay_hosted.text_pool_model_enabled(o.scope_id,o.model)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_fences f WHERE f.offer_id=o.id)
            AND NOT EXISTS(SELECT FROM relay_hosted.source_serving v
                WHERE (v.installation_id,v.source_id)=(p.installation_id,p.source_id) AND v.paused)
            AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
                WHERE (b.installation_id,b.source_id,b.model)=(p.installation_id,p.source_id,p.model))
            AND CASE WHEN p.endpoint LIKE 'https://%' THEN
                relay_hosted.server_account_source(p.installation_id,p.source_id,p.endpoint)
                ELSE relay_hosted.text_source_matches(p.installation_id,p.source_id,1,0,false) END
$$;

-- Reuse key, balance, idempotency, hold, settlement and journal checks.
-- Included capacity is not a paid purchase. Physical concurrency is enforced
-- by the controller's image scheduler, not one slot for the entire model.
DO $migration$
DECLARE original text; revised text;
    purchase constant text := 'PERFORM relay_hosted.reserve_image_purchase(r.id,iid,o.source_id,selected,a.purchase_bound_micro_usd,stamp);';
    state constant text := 'source_state:=relay_hosted.text_source_state(o.source_id,o.model,a.purchase_bound_micro_usd,stamp);';
BEGIN
    original:=pg_get_functiondef('relay_hosted.plan_image_request(text,uuid,bytea,bytea,bytea,text,text,text)'::regprocedure);
    revised:=replace(original,'''offer'',o.id,''source'',o.source_id','''offer'',o.id,''source'',o.source_id,''account_pool'',a.account_pool');
    IF revised=original THEN RAISE EXCEPTION 'unexpected image plan'; END IF;
    EXECUTE revised;
    original:=pg_get_functiondef('relay_hosted.claim_image_request(text,uuid,bytea,bytea,bytea,bytea,uuid,integer,text)'::regprocedure);
    IF strpos(original,purchase)=0 OR strpos(original,state)=0 THEN RAISE EXCEPTION 'unexpected image claim'; END IF;
    revised:=replace(original,purchase,'IF NOT a.account_pool THEN '||purchase||' END IF;');
    EXECUTE replace(revised,state,'IF a.account_pool THEN source_state:=''ready''; ELSE '||state||' END IF;');
END $migration$;

CREATE FUNCTION relay_hosted.consume_account_image(origin text, supplier uuid, request_id uuid,
    requested text, image_action text, image_preset text) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE expiry timestamptz;
BEGIN
    SELECT r.close_by INTO expiry FROM relay_hosted.text_requests r
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.live_image_offers(origin,statement_timestamp()) a ON a.offer_id=o.id
        WHERE r.id=request_id AND r.image_generation AND r.execution='dispatched' AND r.closed_at IS NULL
            AND a.account_pool AND r.held=a.price_micro_usd AND (o.source_id,o.model,a.action,a.preset)
                =(supplier,requested,image_action,image_preset);
    IF expiry IS NULL OR expiry<=clock_timestamp() THEN RETURN false; END IF;
    DELETE FROM relay_hosted.local_account_sends WHERE expires_at<=statement_timestamp();
    INSERT INTO relay_hosted.local_account_sends VALUES(request_id,expiry) ON CONFLICT DO NOTHING;
    RETURN FOUND;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.stage_account_images(text,bytea,uuid,text,text,bigint),
    relay_hosted.refresh_account_images(text,uuid[],uuid[]),relay_hosted.live_image_offers(text,timestamptz),
    relay_hosted.consume_account_image(text,uuid,uuid,text,text,text) FROM PUBLIC;
