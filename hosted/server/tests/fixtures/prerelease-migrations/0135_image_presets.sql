ALTER TABLE relay_hosted.image_generation_offers
    ADD COLUMN preset text NOT NULL DEFAULT 'square' CHECK (preset IN ('square','landscape','portrait','square_2k')),
    ADD COLUMN width integer,
    ADD COLUMN height integer,
    ADD CONSTRAINT image_offer_dimensions CHECK (
        (preset='square' AND width IS NULL AND height IS NULL)
        OR (width IS NOT NULL AND height IS NOT NULL AND width BETWEEN 1 AND 2048 AND height BETWEEN 1 AND 2048
            AND CASE preset WHEN 'landscape' THEN width>height WHEN 'portrait' THEN width<height
                WHEN 'square_2k' THEN width=height AND width BETWEEN 1920 AND 2048
                ELSE width=height AND width<=1024 END));

DROP FUNCTION relay_hosted.publish_image_offer(uuid,text,uuid,uuid,text,text,bigint,bigint,boolean,inet,bigint,bigint,timestamptz,timestamptz,text);
DROP FUNCTION relay_hosted.image_check_step(text,jsonb,inet,text);
DROP FUNCTION relay_hosted.key_image_catalog(text,uuid,bytea,text);
DROP FUNCTION relay_hosted.plan_image_request(text,uuid,bytea,bytea,bytea,text,text);

CREATE FUNCTION relay_hosted.publish_image_offer(id uuid, origin text, scope uuid, source uuid, endpoint text,
    model_id text, provider_rev bigint, proxy_rev bigint, proxied boolean, direct_ip inet,
    sale bigint, purchase_bound bigint, checked timestamptz, expires timestamptz, image_action text,
    image_preset text, output_width integer, output_height integer)
RETURNS uuid LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE iid uuid; rev bigint; scope_expires timestamptz; stamp timestamptz;
    official text; path_suffix text; epoch bigint;
BEGIN
    official:=CASE model_id WHEN 'gpt-image-2.6-sunburst' THEN 'https://api.openai.com/v1'
        WHEN 'gemini-nano-banana-2.1' THEN 'https://generativelanguage.googleapis.com/v1beta'
        WHEN 'grok-imagine-image-2.0' THEN 'https://api.x.ai/v1' END;
    path_suffix:=CASE WHEN model_id='gemini-nano-banana-2.1' THEN '/v1beta' ELSE '/v1' END;
    IF official IS NULL OR endpoint IS NULL OR provider_rev IS NULL OR provider_rev<1
        OR proxy_rev IS NULL OR proxied IS NULL OR checked IS NULL OR expires IS NULL
        OR image_action IS NULL OR image_action NOT IN ('generate','edit')
        OR image_preset IS NULL OR image_preset NOT IN ('square','landscape','portrait','square_2k')
        OR (CASE WHEN direct_ip IS NOT NULL THEN endpoint<>official OR proxied
            ELSE endpoint COLLATE "C" !~ ('^http://(127[.]0[.]0[.]1|\[::1\]):[1-9][0-9]{0,4}'||path_suffix||'$') END)
        THEN RETURN NULL; END IF;
    SELECT h.id,q.expires_at INTO iid,scope_expires FROM relay_hosted.installations h
    JOIN relay_hosted.service_control s ON s.installation_id=h.id
    JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
    WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR SHARE OF h,s,q;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('image-publication:'||scope::text||':'||model_id,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||source::text,0));
    stamp:=clock_timestamp();
    IF NOT relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied)
        OR checked>stamp OR expires<=stamp OR expires>scope_expires
        THEN RETURN NULL; END IF;
    IF EXISTS(SELECT FROM relay_hosted.source_serving v WHERE (v.installation_id,v.source_id)=(iid,source) AND v.paused)
        THEN RETURN NULL; END IF;
    SELECT coalesce(max(o.revision),0)+1 INTO rev FROM relay_hosted.text_offers o
        WHERE (o.scope_id,o.model)=(scope,model_id);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v
        WHERE (v.installation_id,v.source_id)=(iid,source);
    INSERT INTO relay_hosted.text_offers(id,scope_id,source_id,provider_revision,base_url,model,revision,
        max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s)
    VALUES(id,scope,source,provider_rev,endpoint,model_id,rev,8000,1,1,0,0,0,0,180);
    INSERT INTO relay_hosted.image_generation_offers(offer_id,price_micro_usd,purchase_bound_micro_usd,
        proxy_revision,uses_proxy,direct_ipv4,inventory_epoch,checked_at,valid_until,action,preset,width,height)
    VALUES(id,sale,purchase_bound,proxy_rev,proxied,direct_ip,coalesce(epoch,0),checked,expires,image_action,
        image_preset,output_width,output_height);
    RETURN id;
END $$;

CREATE FUNCTION relay_hosted.image_check_step(origin text, profile jsonb, ip inet, action text,
    output_width integer, output_height integer)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; expires timestamptz; stamp timestamptz; epoch bigint; paused boolean;
    op uuid; scope uuid; src uuid; model text; endpoint text; provider_rev bigint; proxy_rev bigint;
    proxied boolean; sale bigint; cost bigint; lifetime integer; saved relay_hosted.text_check_attempts; digest bytea; offer uuid;
    image_action text; image_preset text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR jsonb_typeof(profile) IS DISTINCT FROM 'object'
        OR octet_length(profile::text)>4096 OR action IS NULL OR action NOT IN ('claim','publish')
        OR (action='claim' AND num_nonnulls(output_width,output_height)<>0)
        OR (action='publish' AND (num_nonnulls(output_width,output_height)<>2
            OR output_width NOT BETWEEN 1 AND 2048 OR output_height NOT BETWEEN 1 AND 2048))
        THEN RETURN 'invalid'; END IF;
    op:=(profile->>'operation')::uuid; scope:=(profile->>'scope')::uuid; src:=(profile->>'source')::uuid;
    model:=profile->>'model'; endpoint:=profile->>'endpoint'; provider_rev:=(profile->>'provider_revision')::bigint;
    proxy_rev:=(profile->>'proxy_revision')::bigint; proxied:=(profile->>'uses_proxy')::boolean;
    sale:=(profile->>'price_micro_usd')::bigint; cost:=(profile->>'purchase_bound_micro_usd')::bigint;
    lifetime:=(profile->>'valid_for_s')::integer;
    image_action:=coalesce(profile->>'action','generate');
    image_preset:=coalesce(profile->>'preset','square');
    IF op IS NULL OR scope IS NULL OR src IS NULL OR model IS NULL OR endpoint IS NULL OR provider_rev IS NULL
        OR proxy_rev IS NULL OR proxied IS NULL OR sale IS NULL OR cost IS NULL OR lifetime IS NULL OR lifetime NOT BETWEEN 60 AND 86400
        OR provider_rev<1 OR proxy_rev<0 OR sale<=0 OR cost<=0 OR (ip IS NOT NULL AND (family(ip)<>4 OR masklen(ip)<>32 OR proxied))
        OR image_action NOT IN ('generate','edit') OR image_preset NOT IN ('square','landscape','portrait','square_2k')
        THEN RETURN 'invalid'; END IF;
    SELECT h.id,q.expires_at INTO iid,expires FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR SHARE OF h,s,q;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('image-publication:'||scope::text||':'||model,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    stamp:=clock_timestamp();
    IF expires<=stamp OR NOT relay_hosted.text_source_matches(iid,src,provider_rev,proxy_rev,proxied) THEN RETURN 'denied'; END IF;
    SELECT v.inventory_epoch,v.paused INTO epoch,paused FROM relay_hosted.source_serving v
        WHERE (v.installation_id,v.source_id)=(iid,src);
    epoch:=coalesce(epoch,0);
    IF coalesce(paused,false) THEN RETURN 'denied'; END IF;
    digest:=sha256(convert_to('image-check:'||jsonb_build_array(profile,host(ip))::text,'UTF8'));
    SELECT * INTO saved FROM relay_hosted.text_check_attempts j WHERE j.id=op FOR UPDATE;
    IF FOUND THEN
        IF (saved.scope_id,saved.source_id,saved.digest,saved.inventory_epoch)<>(scope,src,digest,epoch)
            THEN RETURN 'conflict'; END IF;
        IF EXISTS(SELECT FROM relay_hosted.image_generation_offers a WHERE a.offer_id=op) THEN RETURN op::text; END IF;
        IF NOT saved.claimed OR saved.expires_at<=stamp OR action<>'publish' THEN RETURN 'unconfirmed'; END IF;
        IF EXISTS(SELECT FROM relay_hosted.image_purchase_results r WHERE r.attempt_id=op AND r.actual_micro_usd>cost)
            THEN RETURN 'denied'; END IF;
        offer:=relay_hosted.publish_image_offer(op,origin,scope,src,endpoint,model,provider_rev,proxy_rev,proxied,
            ip,sale,cost,stamp,least(expires,stamp+lifetime*interval '1 second'),image_action,
            image_preset,output_width,output_height);
        IF offer IS NULL THEN RETURN 'denied'; END IF;
        UPDATE relay_hosted.text_check_attempts SET expires_at=stamp WHERE id=op;
        RETURN offer::text;
    END IF;
    IF action<>'claim' OR expires<=stamp+interval '155 seconds'
        OR (SELECT count(*) FROM relay_hosted.text_check_attempts j WHERE j.scope_id=scope)>=128
        THEN RETURN 'denied'; END IF;
    IF (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c WHERE c.source_id=src
        ORDER BY c.revision DESC LIMIT 1) IS NULL
        OR relay_hosted.text_source_state(src,model,cost,stamp)<>'ready' THEN RETURN 'capacity'; END IF;
    INSERT INTO relay_hosted.text_check_attempts(id,scope_id,source_id,digest,expires_at,claimed,inventory_epoch)
        VALUES(op,scope,src,digest,least(expires,stamp+interval '180 seconds'),true,epoch);
    PERFORM relay_hosted.reserve_image_purchase(op,iid,src,NULL,cost,stamp);
    RETURN 'claimed';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.live_image_offers(origin text, stamp timestamptz)
RETURNS SETOF relay_hosted.image_generation_offers LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT a.* FROM relay_hosted.installations h
    JOIN relay_hosted.service_control s ON s.installation_id=h.id
    CROSS JOIN LATERAL (
        SELECT DISTINCT ON (o.model,f.action,f.preset) o.* FROM relay_hosted.text_offers o
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=o.id
        WHERE o.scope_id=s.qualification_scope_ref ORDER BY o.model,f.action,f.preset,o.revision DESC
    ) o
    JOIN relay_hosted.image_generation_offers a ON a.offer_id=o.id
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(h.id,o.source_id)
    WHERE h.public_origin=$1 AND s.mode='qualification' AND a.checked_at<=$2 AND a.valid_until>$2
        AND a.inventory_epoch=coalesce(v.inventory_epoch,0) AND NOT coalesce(v.paused,false)
        AND relay_hosted.text_source_matches(h.id,o.source_id,o.provider_revision,a.proxy_revision,a.uses_proxy)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_fences f WHERE f.offer_id=o.id)
        AND (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c
            WHERE c.source_id=o.source_id ORDER BY c.revision DESC LIMIT 1)>=a.purchase_bound_micro_usd
$$;

CREATE FUNCTION relay_hosted.key_image_catalog(origin text, kid uuid, proof bytea, image_action text, image_preset text)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(jsonb_strip_nulls(jsonb_build_object('id',o.model,'object','model',
        'price_micro_usd_per_image',a.price_micro_usd::text,'tariff_revision',o.revision::text,
        'preset',a.preset,'width',a.width,'height',a.height)) ORDER BY o.model),'[]'::jsonb)
    FROM relay_hosted.live_image_offers($1,statement_timestamp()) a JOIN relay_hosted.text_offers o ON o.id=a.offer_id
    WHERE a.action=$4 AND a.preset=$5
    HAVING relay_hosted.qualified_key_workspace($1,$2,$3) IS NOT NULL
$$;

CREATE FUNCTION relay_hosted.plan_image_request(origin text, kid uuid, proof bytea, op bytea, body_tag bytea,
    model_id text, image_action text, image_preset text)
RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; plan jsonb;
BEGIN
    w:=relay_hosted.qualified_key_workspace(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    plan:=relay_hosted.image_generation_repeat(w,kid,op,body_tag);
    IF plan IS NOT NULL THEN RETURN plan; END IF;
    SELECT jsonb_build_object('result','ready','offer',o.id,'source',o.source_id,'endpoint',o.base_url,
        'provider_revision',o.provider_revision,'proxy_revision',CASE WHEN a.uses_proxy THEN a.proxy_revision END,
        'direct_ipv4',host(a.direct_ipv4),
        'dimensions',CASE WHEN a.width IS NOT NULL THEN jsonb_build_object('width',a.width,'height',a.height) END)
        INTO plan
    FROM relay_hosted.live_image_offers(origin,statement_timestamp()) a
    JOIN relay_hosted.text_offers o ON o.id=a.offer_id
    WHERE o.model=model_id AND a.action=image_action AND a.preset=image_preset;
    RETURN coalesce(plan,'{"result":"unoffered"}');
END $$;

REVOKE ALL ON FUNCTION
    relay_hosted.publish_image_offer(uuid,text,uuid,uuid,text,text,bigint,bigint,boolean,inet,bigint,bigint,timestamptz,timestamptz,text,text,integer,integer),
    relay_hosted.image_check_step(text,jsonb,inet,text,integer,integer),
    relay_hosted.key_image_catalog(text,uuid,bytea,text,text),
    relay_hosted.plan_image_request(text,uuid,bytea,bytea,bytea,text,text,text)
    FROM PUBLIC;
