-- Images share the inference journal and dispatch fences, not the token tariff.
CREATE TABLE relay_hosted.image_generation_offers (
    offer_id uuid PRIMARY KEY REFERENCES relay_hosted.text_offers,
    price_micro_usd bigint NOT NULL CHECK (price_micro_usd>0),
    purchase_bound_micro_usd bigint NOT NULL CHECK (purchase_bound_micro_usd>0),
    proxy_revision bigint NOT NULL CHECK (proxy_revision>=0),
    uses_proxy boolean NOT NULL CHECK (NOT uses_proxy OR proxy_revision>0),
    direct_ipv4 inet CHECK (direct_ipv4 IS NULL OR (family(direct_ipv4)=4 AND masklen(direct_ipv4)=32 AND NOT uses_proxy)),
    inventory_epoch bigint NOT NULL CHECK (inventory_epoch>=0),
    checked_at timestamptz NOT NULL,
    valid_until timestamptz NOT NULL CHECK (valid_until>checked_at AND valid_until<=checked_at+interval '24 hours')
);
CREATE TRIGGER sealed_image_offer BEFORE UPDATE OR DELETE ON relay_hosted.image_generation_offers
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE TABLE relay_hosted.image_purchase_attempts (
    id uuid PRIMARY KEY,
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations,
    source_id uuid NOT NULL,
    offer_id uuid REFERENCES relay_hosted.image_generation_offers,
    month_utc date NOT NULL CHECK (extract(day FROM month_utc)=1),
    bound_micro_usd bigint NOT NULL CHECK (bound_micro_usd>0)
);
CREATE TABLE relay_hosted.image_purchase_results (
    attempt_id uuid PRIMARY KEY REFERENCES relay_hosted.image_purchase_attempts,
    actual_micro_usd bigint NOT NULL CHECK (actual_micro_usd>=0),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER sealed_image_purchase_attempt BEFORE UPDATE OR DELETE ON relay_hosted.image_purchase_attempts
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER sealed_image_purchase_result BEFORE UPDATE OR DELETE ON relay_hosted.image_purchase_results
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- Called under the physical source lock, after checking the purchase cap.
CREATE FUNCTION relay_hosted.reserve_image_purchase(id uuid, iid uuid, source uuid, offer uuid, bound bigint, stamp timestamptz)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE period date:=date_trunc('month',stamp AT TIME ZONE 'UTC')::date;
BEGIN
    INSERT INTO relay_hosted.image_purchase_attempts VALUES(id,iid,source,offer,period,bound);
    INSERT INTO relay_hosted.text_purchase_periods AS p (source_id,month_utc,outstanding_micro_usd)
        VALUES(source,period,bound)
        ON CONFLICT (source_id,month_utc) DO UPDATE SET outstanding_micro_usd=p.outstanding_micro_usd+excluded.outstanding_micro_usd;
END $$;

CREATE FUNCTION relay_hosted.record_image_purchase(origin text, id uuid, actual bigint)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE a relay_hosted.image_purchase_attempts; prior bigint;
BEGIN
    IF actual<0 THEN RETURN false; END IF;
    SELECT x.* INTO a FROM relay_hosted.image_purchase_attempts x
        JOIN relay_hosted.installations i ON i.id=x.installation_id
        WHERE i.public_origin=origin AND x.id=record_image_purchase.id;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||a.source_id::text,0));
    SELECT r.actual_micro_usd INTO prior FROM relay_hosted.image_purchase_results r WHERE r.attempt_id=a.id;
    IF FOUND THEN RETURN prior=actual; END IF;
    INSERT INTO relay_hosted.image_purchase_results(attempt_id,actual_micro_usd) VALUES(a.id,actual);
    UPDATE relay_hosted.text_purchase_periods p SET outstanding_micro_usd=p.outstanding_micro_usd-a.bound_micro_usd,
        accounted_micro_usd=p.accounted_micro_usd+actual WHERE (p.source_id,p.month_utc)=(a.source_id,a.month_utc);
    IF NOT FOUND THEN RAISE EXCEPTION 'image purchase projection mismatch'; END IF;
    IF actual>a.bound_micro_usd THEN
        INSERT INTO relay_hosted.text_fences(offer_id)
            SELECT f.offer_id FROM relay_hosted.image_generation_offers f WHERE f.offer_id=coalesce(a.offer_id,a.id)
            ON CONFLICT DO NOTHING;
    END IF;
    RETURN true;
END $$;

ALTER TABLE relay_hosted.text_requests ADD COLUMN image_generation boolean NOT NULL DEFAULT false,
    DROP CONSTRAINT qualified_zero_output,
    ADD CONSTRAINT qualified_zero_output CHECK (CASE WHEN gemini_storage OR image_generation THEN
        output_bound=0 AND NOT streaming AND cache_policy=0 AND websocket_features IS NULL
            AND NOT (gemini_storage AND image_generation)
        ELSE output_bound>0 OR (output_bound=0 AND CASE
            WHEN websocket_features IS NOT NULL THEN websocket_features&24<>0
            ELSE NOT streaming AND cache_policy BETWEEN 1 AND 3 END)
        END);
CREATE TRIGGER sealed_image_generation BEFORE UPDATE OF image_generation ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- Operator-only publication after a successful check of the exact square image profile.
-- No text inventory row: this offer cannot enter a text catalog or text dispatch.
CREATE FUNCTION relay_hosted.publish_image_generation(id uuid, origin text, scope uuid, source uuid, endpoint text,
    model_id text, provider_rev bigint, proxy_rev bigint, proxied boolean, direct_ip inet,
    sale bigint, purchase_bound bigint, checked timestamptz, expires timestamptz)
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
    INSERT INTO relay_hosted.image_generation_offers
        VALUES(id,sale,purchase_bound,proxy_rev,proxied,direct_ip,coalesce(epoch,0),checked,expires);
    RETURN id;
END $$;

-- The restricted operator claims a single paid probe; only its bound profile can be published.
CREATE FUNCTION relay_hosted.image_check_step(origin text, profile jsonb, ip inet, action text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; expires timestamptz; stamp timestamptz; epoch bigint; paused boolean;
    op uuid; scope uuid; src uuid; model text; endpoint text; provider_rev bigint; proxy_rev bigint;
    proxied boolean; sale bigint; cost bigint; lifetime integer; saved relay_hosted.text_check_attempts; digest bytea; offer uuid;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR jsonb_typeof(profile) IS DISTINCT FROM 'object'
        OR octet_length(profile::text)>4096 OR action IS NULL OR action NOT IN ('claim','publish')
        THEN RETURN 'invalid'; END IF;
    op:=(profile->>'operation')::uuid; scope:=(profile->>'scope')::uuid; src:=(profile->>'source')::uuid;
    model:=profile->>'model'; endpoint:=profile->>'endpoint'; provider_rev:=(profile->>'provider_revision')::bigint;
    proxy_rev:=(profile->>'proxy_revision')::bigint; proxied:=(profile->>'uses_proxy')::boolean;
    sale:=(profile->>'price_micro_usd')::bigint; cost:=(profile->>'purchase_bound_micro_usd')::bigint;
    lifetime:=(profile->>'valid_for_s')::integer;
    IF op IS NULL OR scope IS NULL OR src IS NULL OR model IS NULL OR endpoint IS NULL OR provider_rev IS NULL
        OR proxy_rev IS NULL OR proxied IS NULL OR sale IS NULL OR cost IS NULL OR lifetime IS NULL OR lifetime NOT BETWEEN 60 AND 86400
        OR provider_rev<1 OR proxy_rev<0 OR sale<=0 OR cost<=0 OR (ip IS NOT NULL AND (family(ip)<>4 OR masklen(ip)<>32 OR proxied))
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
        offer:=relay_hosted.publish_image_generation(op,origin,scope,src,endpoint,model,provider_rev,proxy_rev,proxied,
            ip,sale,cost,stamp,least(expires,stamp+lifetime*interval '1 second'));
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

CREATE FUNCTION relay_hosted.withdraw_image_generation(origin text, offer uuid)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers;
BEGIN
    SELECT x.* INTO o FROM relay_hosted.text_offers x JOIN relay_hosted.image_generation_offers a ON a.offer_id=x.id
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=x.scope_id
        JOIN relay_hosted.installations i ON i.id=s.installation_id WHERE x.id=offer AND i.public_origin=origin FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('image-publication:'||o.scope_id::text||':'||o.model,0));
    INSERT INTO relay_hosted.text_fences(offer_id) VALUES(offer) ON CONFLICT DO NOTHING;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.live_image_offers(origin text, stamp timestamptz)
RETURNS SETOF relay_hosted.image_generation_offers LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT a.* FROM relay_hosted.installations h
    JOIN relay_hosted.service_control s ON s.installation_id=h.id
    CROSS JOIN LATERAL (
        SELECT DISTINCT ON (o.model) o.* FROM relay_hosted.text_offers o
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=o.id
        WHERE o.scope_id=s.qualification_scope_ref ORDER BY o.model,o.revision DESC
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

CREATE FUNCTION relay_hosted.key_image_catalog(origin text, kid uuid, proof bytea)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object('id',o.model,'object','model',
        'price_micro_usd_per_image',a.price_micro_usd::text,'tariff_revision',o.revision::text)
        ORDER BY o.model),'[]'::jsonb)
    FROM relay_hosted.live_image_offers($1,statement_timestamp()) a JOIN relay_hosted.text_offers o ON o.id=a.offer_id
    HAVING relay_hosted.qualified_key_workspace($1,$2,$3) IS NOT NULL
$$;

CREATE FUNCTION relay_hosted.image_generation_repeat(space uuid, kid uuid, op bytea, body_tag bytea)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN r.input_tag<>$4 OR NOT r.image_generation THEN '{"result":"conflict"}'::jsonb
        ELSE jsonb_build_object('result',CASE WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END,'rid',r.id) END
    FROM relay_hosted.text_requests r WHERE (r.workspace_id,r.key_id,r.operation_tag)=($1,$2,$3)
$$;

CREATE FUNCTION relay_hosted.plan_image_generation(origin text, kid uuid, proof bytea, op bytea, body_tag bytea, model_id text)
RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; plan jsonb;
BEGIN
    w:=relay_hosted.qualified_key_workspace(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    plan:=relay_hosted.image_generation_repeat(w,kid,op,body_tag);
    IF plan IS NOT NULL THEN RETURN plan; END IF;
    SELECT jsonb_build_object('result','ready','offer',o.id,'source',o.source_id,'endpoint',o.base_url,
        'provider_revision',o.provider_revision,'proxy_revision',CASE WHEN a.uses_proxy THEN a.proxy_revision END,
        'direct_ipv4',host(a.direct_ipv4)) INTO plan
    FROM relay_hosted.live_image_offers(origin,statement_timestamp()) a
    JOIN relay_hosted.text_offers o ON o.id=a.offer_id WHERE o.model=model_id;
    RETURN coalesce(plan,'{"result":"unoffered"}');
END $$;

CREATE FUNCTION relay_hosted.claim_image_generation(origin text, kid uuid, proof bytea, op bytea, body_tag bytea,
    send_tag bytea, selected uuid, bytes integer)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; bal bigint; stamp timestamptz; live_until timestamptz; rev bigint; iid uuid;
    o relay_hosted.text_offers; a relay_hosted.image_generation_offers; r relay_hosted.text_requests;
    prior jsonb; source_state text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR bytes NOT BETWEEN 1 AND 8000
        OR octet_length(op)<>32 OR octet_length(body_tag)<>32 OR octet_length(send_tag)<>32
        THEN RETURN '{"result":"invalid"}'; END IF;
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    SELECT available_micro_usd INTO STRICT bal FROM relay_hosted.wallets WHERE workspace_id=w FOR NO KEY UPDATE;
    SELECT least(k.expires_at,q.expires_at),s.admission_epoch,s.installation_id INTO live_until,rev,iid
        FROM relay_hosted.customer_keys k JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=q.id
        WHERE k.id=kid AND k.workspace_id=w AND k.paused_at IS NULL AND k.revoked_at IS NULL FOR SHARE OF k;
    IF NOT FOUND OR live_until<=clock_timestamp() OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    prior:=relay_hosted.image_generation_repeat(w,kid,op,body_tag);
    IF prior IS NOT NULL THEN RETURN prior; END IF;
    SELECT x.* INTO o FROM relay_hosted.text_offers x
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=x.id WHERE x.id=selected;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('image-publication:'||o.scope_id::text||':'||o.model,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||o.source_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||w::text,0));
    stamp:=clock_timestamp();
    IF live_until<=stamp THEN RETURN '{"result":"denied"}'; END IF;
    SELECT f.* INTO a FROM relay_hosted.live_image_offers(origin,stamp) f WHERE f.offer_id=selected;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    IF bal<a.price_micro_usd THEN RETURN '{"result":"funds"}'; END IF;
    source_state:=relay_hosted.text_source_state(o.source_id,o.model,a.purchase_bound_micro_usd,stamp);
    IF source_state IS DISTINCT FROM 'ready' OR relay_hosted.text_workspace_dispatch_full(w)
        OR (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=w AND x.closed_at IS NULL)>=20
        THEN RETURN '{"result":"capacity"}'; END IF;

    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,claimed_at,execution,image_generation)
    VALUES(w,kid,selected,rev,op,body_tag,send_tag,bytes,0,a.price_micro_usd,stamp,stamp+interval '30 seconds',
        stamp+o.close_after_s*interval '1 second',stamp,'dispatched',true) RETURNING * INTO r;
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-r.held,reserved_micro_usd=reserved_micro_usd+r.held,
        revision=revision+1 WHERE workspace_id=w;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');

    PERFORM relay_hosted.reserve_image_purchase(r.id,iid,o.source_id,selected,a.purchase_bound_micro_usd,stamp);
    RETURN jsonb_build_object('result','claimed','rid',r.id);
END $$;

CREATE FUNCTION relay_hosted.finish_image_generation(rid uuid, seal bytea, outcome text)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests;
BEGIN
    IF outcome NOT IN ('completed','rejected','unknown') THEN RETURN false; END IF;
    PERFORM FROM relay_hosted.wallets w JOIN relay_hosted.text_requests x ON x.workspace_id=w.workspace_id
        WHERE x.id=rid AND x.send_tag=seal AND x.image_generation FOR NO KEY UPDATE OF w;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT * INTO STRICT r FROM relay_hosted.text_requests WHERE id=rid FOR UPDATE;
    IF r.closed_at IS NOT NULL OR r.execution<>'dispatched' OR r.close_by<=clock_timestamp() THEN RETURN false; END IF;
    IF outcome='unknown' THEN
        UPDATE relay_hosted.text_requests SET execution='uncertain',accounting='pending' WHERE id=rid;
    ELSIF outcome='rejected' THEN
        PERFORM relay_hosted.close_text(r,'failed','policy_waiver');
    ELSE
        UPDATE relay_hosted.text_requests SET execution='completed',accounting='settled',basis='provider_final',
            valued=r.held,charged=r.held,closed_at=clock_timestamp() WHERE id=rid RETURNING * INTO r;
        UPDATE relay_hosted.wallets SET reserved_micro_usd=reserved_micro_usd-r.held,revision=revision+1
            WHERE workspace_id=r.workspace_id AND reserved_micro_usd>=r.held;
        IF NOT FOUND THEN RAISE EXCEPTION 'reservation projection mismatch'; END IF;
        PERFORM relay_hosted.record_request_journal(r,'request_close');
    END IF;
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_receipt(r relay_hosted.text_requests)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('request_id',r.id,'key_id',r.key_id,'model',o.model,'tariff_revision',o.revision::text,
        'started_at_s',floor(extract(epoch FROM r.started_at))::bigint,'execution',r.execution,'accounting',r.accounting,'basis',r.basis,
        'input_tokens',r.input_tokens::text,'cached_tokens',r.cached_tokens::text,'output_tokens',r.output_tokens::text,
        'total_tokens',(r.input_tokens::numeric+r.output_tokens)::text,
        'currency','USD','precision',6,'hold_micro_usd',r.held::text,'charge_micro_usd',r.charged::text,
        'wallet_receipt_id',(SELECT j.id FROM relay_hosted.journal_transactions j WHERE j.request_id=r.id AND j.operation_kind='request_close'),
        'credit',(SELECT jsonb_build_object('wallet_receipt_id',j.id,'amount_micro_usd',c.amount_micro_usd::text)
            FROM relay_hosted.text_customer_credits c JOIN relay_hosted.journal_transactions j USING(request_id)
            WHERE c.request_id=r.id AND j.operation_kind='request_credit'))
        || CASE WHEN r.image_generation THEN jsonb_build_object('operation','image_generation',
            'image_count',CASE WHEN r.execution='completed' THEN 1 END) ELSE '{}'::jsonb END
        || CASE WHEN e.snapshot IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write_usage',
            CASE WHEN r.cache_priced THEN e.snapshot||'{"state":"priced"}'::jsonb ELSE e.snapshot END) END
        || CASE WHEN g.request_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_storage',
            jsonb_build_object('action',g.action,'name','cachedContents/'||g.cache_id,
                'tokens',u.tokens::text,'storage_seconds',u.storage_seconds::text)) END
    FROM relay_hosted.text_offers o
    LEFT JOIN relay_hosted.text_cache_evidence c ON c.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_cache_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_evidence terminal ON terminal.request_id=r.id
    LEFT JOIN relay_hosted.gemini_cache_commands g ON g.request_id=r.id
    LEFT JOIN relay_hosted.gemini_cache_usage u ON u.request_id=r.id
    CROSS JOIN LATERAL (SELECT CASE WHEN r.cache_policy=0 THEN c.snapshot
        WHEN r.basis='provider_final' THEN t.snapshot
        WHEN terminal.observed_at<r.close_by THEN coalesce(t.snapshot,c.snapshot)
        ELSE coalesce(c.snapshot,t.snapshot) END snapshot) e
    WHERE o.id=r.offer_id
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_receipt(r relay_hosted.text_requests)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT relay_hosted.text_receipt(r) || jsonb_build_object(
        'started_at_ms',floor(extract(epoch FROM r.started_at)*1000)::bigint,'usage_quality',CASE
        WHEN r.image_generation THEN 'unknown'
        WHEN r.basis='provider_final' THEN 'final'
        WHEN r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL THEN 'partial'
        ELSE 'unknown' END,
        'elapsed_ms',t.elapsed_ms,
        'generation_tokens_per_second',round(t.generation_tokens*1000/t.generation_ms::numeric,2))
    || coalesce((SELECT jsonb_build_object('usage_quality','final','input_tokens',l.input_tokens::text,
        'cached_tokens',l.cached_tokens::text,'output_tokens',l.output_tokens::text,
        'total_tokens',(l.input_tokens::numeric+l.output_tokens)::text)
        FROM relay_hosted.text_late_usage l WHERE l.request_id=r.id),'{}')
    FROM (VALUES (1)) AS receipt(anchor)
    LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=r.id AND r.execution='completed'
        AND t.observed_at>statement_timestamp()-CASE WHEN t.generation_ms IS NULL THEN interval '168 hours' ELSE interval '720 hours' END
$$;

REVOKE ALL ON FUNCTION
    relay_hosted.reserve_image_purchase(uuid,uuid,uuid,uuid,bigint,timestamptz),
    relay_hosted.record_image_purchase(text,uuid,bigint),
    relay_hosted.publish_image_generation(uuid,text,uuid,uuid,text,text,bigint,bigint,boolean,inet,bigint,bigint,timestamptz,timestamptz),
    relay_hosted.image_check_step(text,jsonb,inet,text),
    relay_hosted.withdraw_image_generation(text,uuid),
    relay_hosted.live_image_offers(text,timestamptz),
    relay_hosted.key_image_catalog(text,uuid,bytea),
    relay_hosted.image_generation_repeat(uuid,uuid,bytea,bytea),
    relay_hosted.plan_image_generation(text,uuid,bytea,bytea,bytea,text),
    relay_hosted.claim_image_generation(text,uuid,bytea,bytea,bytea,bytea,uuid,integer),
    relay_hosted.finish_image_generation(uuid,bytea,text)
    FROM PUBLIC;
