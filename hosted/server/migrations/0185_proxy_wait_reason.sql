-- A proxy wait is not evidence that a model failed. Old executors keep
-- seeing "busy"; both contracts perform exactly one locked claim.
CREATE FUNCTION relay_hosted.claim_proxied_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint, proxy_tag bytea, shared_limit integer, path_limit integer,
    proxy_pin inet, detailed boolean) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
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
    IF occupied IS NULL THEN RETURN CASE WHEN detailed THEN 'proxy_busy' ELSE 'busy' END; END IF;
    result:=relay_hosted.claim_bound_text_candidate(origin,rid,aid,space,kid,src,model,auth_rev,tariff_rev,
        bound,tag,input_cap,output_cap,inventory,purchase_rev);
    IF result IS DISTINCT FROM 'claimed' THEN RETURN result; END IF;
    INSERT INTO relay_hosted.active_proxy_turns VALUES (rid,proxy_tag,inventory,shared_limit);
    RETURN 'claimed:'||(occupied+1)::text;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.claim_proxied_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,
    bigint,bigint,bytea,integer,integer,uuid,bigint,bytea,integer,integer,inet,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.claim_proxied_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint, proxy_tag bytea, shared_limit integer, path_limit integer,
    proxy_pin inet) RETURNS text LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    SELECT relay_hosted.claim_proxied_text_candidate($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,
        $11,$12,$13,$14,$15,$16,$17,$18,$19,false)
$$;
