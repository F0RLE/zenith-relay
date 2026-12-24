-- Keep the supplier and proxy pins separate. A previous direct observation
-- cannot qualify a proxy, and a changed proxy requires a fresh observation.
ALTER TABLE relay_hosted.text_inventory DROP CONSTRAINT text_inventory_check2,
    ADD COLUMN proxy_ipv4 inet,
    ADD CONSTRAINT text_inventory_pins CHECK (
        (direct_ipv4 IS NULL AND proxy_ipv4 IS NULL) OR
        (direct_ipv4 IS NOT NULL AND family(direct_ipv4)=4 AND masklen(direct_ipv4)=32
         AND base_url LIKE 'https://%' AND uses_proxy=(proxy_ipv4 IS NOT NULL)
         AND (proxy_ipv4 IS NULL OR (family(proxy_ipv4)=4 AND masklen(proxy_ipv4)=32))));

CREATE FUNCTION relay_hosted.record_text_check(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, endpoint text, model_id text, label text, input_limit integer,
    output_limit integer, multiplier integer, overhead integer, closure integer, lifetime integer, pin inet, proxy_pin inet)
    RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; expiry timestamptz; stamp timestamptz; prev relay_hosted.text_inventory; expected bytea;
    epoch bigint; wire text;
BEGIN
    IF proxy_pin IS NULL THEN
        RETURN relay_hosted.record_text_check(origin,scope,item,source,provider_rev,proxy_rev,proxied,endpoint,
            model_id,label,input_limit,output_limit,multiplier,overhead,closure,lifetime,pin);
    END IF;
    wire:=relay_hosted.text_endpoint_wire(endpoint);
    IF proxied IS NOT TRUE OR proxy_rev<=0 OR pin IS NULL OR endpoint NOT LIKE 'https://%'
        OR family(pin)<>4 OR masklen(pin)<>32 OR family(proxy_pin)<>4 OR masklen(proxy_pin)<>32
        OR wire IS NULL OR (wire NOT IN ('responses','chat_completions') AND
        model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$') THEN RETURN false; END IF;
    expected:=sha256(convert_to(jsonb_build_object('id',item,'scope',scope,'source',source,
        'source_label',label,'endpoint',endpoint,'model',model_id,'provider_revision',provider_rev,
        'proxy_revision',proxy_rev,'uses_proxy',true,'max_input_bytes',input_limit,'max_output_tokens',output_limit,
        'tokens_per_byte',multiplier,'overhead_tokens',overhead,'close_after_s',closure,'valid_for_s',lifetime,
        'direct_ipv4',host(pin),'proxy_ipv4',host(proxy_pin))::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,expiry FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v
        WHERE (v.installation_id,v.source_id)=(iid,source);
    epoch:=coalesce(epoch,0);
    stamp:=clock_timestamp();
    IF iid IS NULL OR expiry<=stamp OR lifetime NOT BETWEEN 60 AND 86400 OR NOT EXISTS(
        SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.scope_id=scope AND j.source_id=source
            AND j.digest=expected AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=epoch)
        OR NOT relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,true) THEN RETURN false; END IF;
    SELECT * INTO prev FROM relay_hosted.text_inventory WHERE id=item;
    IF FOUND THEN RETURN (prev.scope_id,prev.source_id,prev.provider_revision,prev.proxy_revision,prev.uses_proxy,prev.base_url,
        prev.model,prev.source_label,prev.max_input_bytes,prev.max_output_tokens,prev.tokens_per_byte,prev.overhead_tokens,
        prev.close_after_s,prev.inventory_epoch,prev.wire_api,prev.direct_ipv4,prev.proxy_ipv4)
        =(scope,source,provider_rev,proxy_rev,true,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,
            closure,epoch,wire,pin,proxy_pin) AND prev.valid_until>stamp; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_inventory i WHERE i.scope_id=scope
        AND (isfinite(expiry) OR i.valid_until>stamp))>=128 THEN RETURN false; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,checked_at,valid_until,
        direct_ipv4,inventory_epoch,wire_api,proxy_ipv4)
        VALUES(item,scope,source,provider_rev,proxy_rev,true,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,
            closure,stamp,least(expiry,stamp+lifetime*interval '1 second'),pin,epoch,wire,proxy_pin);
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item,scope,model_id);
    RETURN true;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,
    integer,integer,integer,integer,integer,integer,inet,inet) FROM PUBLIC;

-- One row only while a generation owns a slot. The identity is an installation
-- HMAC over the canonical vault route, not a hostname or a credential.
CREATE TABLE relay_hosted.active_proxy_turns (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests(id) ON DELETE CASCADE,
    route_tag bytea NOT NULL CHECK(octet_length(route_tag)=32),
    item uuid NOT NULL,
    capacity integer NOT NULL CHECK(capacity BETWEEN 1 AND 128)
);
CREATE INDEX active_proxy_capacity ON relay_hosted.active_proxy_turns(route_tag,item);

CREATE FUNCTION relay_hosted.release_proxy_turn() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    DELETE FROM relay_hosted.active_proxy_turns WHERE request_id=NEW.id;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.release_proxy_turn() FROM PUBLIC;
CREATE TRIGGER release_proxy_turn AFTER UPDATE OF closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND NEW.closed_at IS NOT NULL)
    EXECUTE FUNCTION relay_hosted.release_proxy_turn();

CREATE FUNCTION relay_hosted.claim_proxied_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint, proxy_tag bytea, shared_limit integer, path_limit integer,
    proxy_pin inet) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE occupied integer; same_path integer; existing integer; result text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR octet_length(proxy_tag) IS DISTINCT FROM 32
        OR coalesce(shared_limit,0) NOT BETWEEN 1 AND 128 OR coalesce(path_limit,0) NOT BETWEEN 1 AND 128
        OR NOT EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=inventory AND i.source_id=src
            AND i.uses_proxy AND i.proxy_ipv4 IS NOT DISTINCT FROM proxy_pin)
        OR EXISTS(SELECT FROM relay_hosted.owner_proxy_sources b JOIN relay_hosted.owner_saved_proxies p
            ON (p.installation_id,p.id)=(b.installation_id,b.proxy_id)
            WHERE b.source_id=src AND p.route_tag<>proxy_tag)
        THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-proxy:'||encode(proxy_tag,'hex'),0));
    SELECT count(*),count(*) FILTER(WHERE item=inventory),min(capacity) INTO occupied,same_path,existing
        FROM relay_hosted.active_proxy_turns WHERE route_tag=proxy_tag;
    IF occupied>=least(shared_limit,existing) OR same_path>=path_limit THEN RETURN 'busy'; END IF;
    result:=relay_hosted.claim_text_candidate(origin,rid,aid,space,kid,src,model,auth_rev,tariff_rev,
        bound,tag,input_cap,output_cap,inventory,purchase_rev);
    IF result IS DISTINCT FROM 'claimed' THEN RETURN result; END IF;
    INSERT INTO relay_hosted.active_proxy_turns VALUES (rid,proxy_tag,inventory,shared_limit);
    RETURN 'claimed:'||(occupied+1)::text;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.claim_proxied_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,
    bigint,bigint,bytea,integer,integer,uuid,bigint,bytea,integer,integer,inet) FROM PUBLIC;
