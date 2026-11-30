-- A model offer and its suppliers use the same checked native wire format.
-- Existing evidence remains Responses-only, regardless of the model name.
ALTER TABLE relay_hosted.text_inventory ADD COLUMN wire_api text NOT NULL DEFAULT 'responses'
    CHECK (wire_api IN ('responses','messages','gemini'));

CREATE OR REPLACE FUNCTION relay_hosted.approve_web_source(origin text,tag bytea,op uuid,name text,url text,declared text[],proxied boolean,
    verifier bytea,mac bytea,proof_credential bytea,proof_revision bigint,proof_counter bigint,
    proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; prior relay_hosted.web_source_intakes;
    stamp timestamptz; outcome text; signer uuid; model_pattern text;
BEGIN
    model_pattern:=CASE WHEN url LIKE '%/v1' THEN '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        ELSE '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$' END;
    IF origin NOT LIKE 'https://%' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR name IS NULL OR name<>btrim(name) OR char_length(name) NOT BETWEEN 1 AND 80 OR name ~ '[[:cntrl:]]'
        OR url IS NULL OR octet_length(url)>256
        OR url !~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/(v1(/messages)?|v1beta)$'
        OR declared IS NULL OR cardinality(declared)>128 OR coalesce(array_ndims(declared),1)<>1
        OR EXISTS(SELECT FROM unnest(declared) m WHERE m IS NULL OR m COLLATE "C" !~ model_pattern)
        OR (SELECT count(DISTINCT lower(m COLLATE "C")) FROM unnest(declared) m)<>cardinality(declared)
        OR proxied IS NULL OR octet_length(verifier) IS DISTINCT FROM 32 OR octet_length(mac) IS DISTINCT FROM 32
        THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    -- Never take the intake lock before the owner fence.
    PERFORM pg_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.web_source_intakes AS w WHERE (w.installation_id,w.operation_id)=(iid,op);
    IF FOUND THEN
        RETURN CASE WHEN (prior.actor,prior.label,prior.endpoint,prior.models,prior.proxied)
                IS DISTINCT FROM (sess.user_id,name,url,declared,proxied) THEN 'conflict'
            WHEN prior.committed_at IS NOT NULL THEN 'conflict'
            WHEN (prior.session_tag,prior.verifier_digest,prior.payload_mac) IS DISTINCT FROM (tag,verifier,mac)
                THEN 'conflict'
            WHEN prior.expires_at<=stamp THEN 'expired'
            ELSE 'approved' END;
    END IF;
    IF EXISTS(SELECT FROM relay_hosted.static_source_provisions p WHERE (p.installation_id,p.operation_id)=(iid,op))
        THEN RETURN 'conflict'; END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    DELETE FROM relay_hosted.web_source_intakes w
        WHERE w.installation_id=iid AND w.committed_at IS NULL AND w.expires_at<=stamp;
    IF (SELECT count(*) FROM relay_hosted.web_source_intakes w
        WHERE w.installation_id=iid AND w.committed_at IS NULL)>=24 THEN RETURN 'limit'; END IF;
    SELECT p.outcome,p.confirmer,p.verified_at INTO outcome,signer,stamp FROM relay_hosted.confirm_owner_payment(
        sess,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms) p;
    IF outcome<>'verified' THEN RETURN outcome; END IF;
    INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,actor,confirmed_by_passkey_id,
        label,endpoint,models,proxied,session_tag,verifier_digest,payload_mac,expires_at)
        VALUES(iid,op,sess.user_id,signer,name,url,declared,proxied,tag,verifier,mac,stamp+interval '2 minutes');
    RETURN 'approved';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.record_text_check(origin text,scope uuid,item uuid,source uuid,provider_rev bigint,
    proxy_rev bigint,proxied boolean,endpoint text,model_id text,label text,input_limit integer,output_limit integer,
    multiplier integer,overhead integer,closure integer,lifetime integer,pin inet)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; expiry timestamptz; stamp timestamptz; prev relay_hosted.text_inventory; expected bytea; profile jsonb;
    epoch bigint; wire text;
BEGIN
    IF endpoint IS NULL OR octet_length(endpoint)>256
        OR endpoint !~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/(v1(/messages)?|v1beta)$' THEN RETURN false; END IF;
    wire:=CASE WHEN endpoint LIKE '%/v1/messages' THEN 'messages'
               WHEN endpoint LIKE '%/v1beta' THEN 'gemini' ELSE 'responses' END;
    IF wire<>'responses' AND model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$' THEN RETURN false; END IF;
    IF pin IS NULL THEN
        IF endpoint NOT LIKE 'http://%' THEN RETURN false; END IF;
    ELSIF family(pin)<>4 OR masklen(pin)<>32 OR proxied OR endpoint NOT LIKE 'https://%' THEN RETURN false;
    END IF;
    profile:=jsonb_build_object('id',item,'scope',scope,'source',source,'source_label',label,'endpoint',endpoint,
        'model',model_id,'provider_revision',provider_rev,'proxy_revision',proxy_rev,'uses_proxy',proxied,
        'max_input_bytes',input_limit,'max_output_tokens',output_limit,'tokens_per_byte',multiplier,'overhead_tokens',overhead,
        'close_after_s',closure,'valid_for_s',lifetime);
    IF pin IS NOT NULL THEN profile:=profile||jsonb_build_object('direct_ipv4',host(pin)); END IF;
    expected:=sha256(convert_to(profile::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,expiry FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v WHERE (v.installation_id,v.source_id)=(iid,source);
    epoch:=coalesce(epoch,0);
    stamp:=clock_timestamp();
    IF iid IS NULL OR expiry<=stamp OR lifetime NOT BETWEEN 60 AND 86400 OR NOT EXISTS(
        SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.scope_id=scope AND j.source_id=source
            AND j.digest=expected AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=epoch)
        OR NOT relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied) THEN RETURN false; END IF;
    SELECT * INTO prev FROM relay_hosted.text_inventory WHERE id=item;
    IF FOUND THEN RETURN (prev.scope_id,prev.source_id,prev.provider_revision,prev.proxy_revision,prev.uses_proxy,prev.base_url,
        prev.model,prev.source_label,prev.max_input_bytes,prev.max_output_tokens,prev.tokens_per_byte,prev.overhead_tokens,
        prev.close_after_s,prev.inventory_epoch,prev.wire_api)
        =(scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,closure,epoch,wire)
        AND prev.direct_ipv4 IS NOT DISTINCT FROM pin AND prev.valid_until>stamp; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_inventory WHERE scope_id=scope)>=128 THEN RETURN false; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,checked_at,valid_until,
        direct_ipv4,inventory_epoch,wire_api)
        VALUES(item,scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,
            closure,stamp,least(expiry,stamp+lifetime*interval '1 second'),pin,epoch,wire);
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item,scope,model_id);
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.text_compatible_supply(scope uuid,model_id text,inputs integer,outputs integer,
    multiplier integer,overhead integer,closure integer,fresh_only boolean,wire text)
RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT s.* FROM (
        SELECT DISTINCT ON (i.source_id) i.* FROM relay_hosted.text_supply_binding i
        JOIN relay_hosted.text_inventory original ON original.id=i.id AND original.wire_api=wire
        WHERE (i.scope_id,i.model,i.tokens_per_byte,i.overhead_tokens,i.close_after_s)
            = (scope,model_id,multiplier,overhead,closure)
            AND i.max_input_bytes>=inputs AND i.max_output_tokens>=outputs
        ORDER BY i.source_id,i.checked_at DESC,i.id
    ) s
    WHERE NOT fresh_only OR (least(s.valid_until,s.scope_expires_at)>statement_timestamp()
        AND NOT relay_hosted.text_inventory_fenced(s.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.service_control c
            LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,s.source_id)
            LEFT JOIN relay_hosted.source_model_blocks b
                ON (b.installation_id,b.source_id,b.model)=(c.installation_id,s.source_id,s.model)
            WHERE c.qualification_scope_ref=s.scope_id AND (v.paused OR b.model IS NOT NULL)))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_offer_supply(o relay_hosted.text_offers)
RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT i.* FROM relay_hosted.text_inventory anchor
    CROSS JOIN LATERAL relay_hosted.text_compatible_supply(o.scope_id,o.model,o.max_input_bytes,o.max_output_tokens,
        o.tokens_per_byte,o.overhead_tokens,o.close_after_s,true,anchor.wire_api) i
    WHERE anchor.id=o.inventory_id AND i.rate_revision IS NOT NULL
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_basis_supply(i relay_hosted.text_inventory,fresh_only boolean)
RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT * FROM relay_hosted.text_compatible_supply(i.scope_id,i.model,i.max_input_bytes,i.max_output_tokens,
        i.tokens_per_byte,i.overhead_tokens,i.close_after_s,fresh_only,i.wire_api)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_text_supply(origin text,tag bytea,item uuid)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE i relay_hosted.text_inventory; o relay_hosted.text_offers; p relay_hosted.text_supply_policies; wire text;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT t.* INTO i FROM relay_hosted.text_inventory t
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=t.scope_id
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin AND t.id=item;
    IF NOT FOUND THEN RETURN jsonb_build_object('result','missing'); END IF;
    SELECT t.* INTO o FROM relay_hosted.text_offers t JOIN relay_hosted.text_model_rules r ON r.last_offer=t.id
        WHERE (r.scope_id,r.model)=(i.scope_id,i.model) AND r.enabled;
    SELECT z.wire_api INTO wire FROM relay_hosted.text_inventory z WHERE z.id=o.inventory_id;
    p:=relay_hosted.current_text_supply_policy(i.scope_id,i.model);
    RETURN jsonb_build_object('result','ok','revision',coalesce(p.revision,0)::text,
        'primary',coalesce(p.primary_kind,'api'),'backup_sources',coalesce(p.backup_sources,ARRAY[]::uuid[]),
        'subscription_qualified',coalesce(relay_hosted.text_offer_has_subscription(o.id,statement_timestamp()),false),
        'api_sources',coalesce((
            SELECT jsonb_agg(jsonb_build_object('id',a.source_id,'label',a.source_label,
                'budgeted',relay_hosted.text_backup_budgeted(a.source_id),
                'eligible',EXISTS(SELECT FROM relay_hosted.text_offer_supply(o) x WHERE x.id=a.id),
                'below_cost',o.id IS NOT NULL AND (a.input_rate>o.input_rate OR a.cached_rate>o.cached_rate OR a.output_rate>o.output_rate))
                ORDER BY a.source_label,a.source_id)
            FROM relay_hosted.text_compatible_supply(i.scope_id,i.model,
                coalesce(o.max_input_bytes,i.max_input_bytes),coalesce(o.max_output_tokens,i.max_output_tokens),
                coalesce(o.tokens_per_byte,i.tokens_per_byte),coalesce(o.overhead_tokens,i.overhead_tokens),
                coalesce(o.close_after_s,i.close_after_s),false,coalesce(wire,i.wire_api)) a WHERE a.rate_revision IS NOT NULL
        ),'[]'));
END $$;

CREATE FUNCTION relay_hosted.reserve_published_text(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean,wire text)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE oid uuid; v bigint; workspace uuid;
BEGIN
    workspace:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF workspace IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=workspace FOR NO KEY UPDATE;
    SELECT l.id,l.revision INTO oid,v FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_model_rules r ON r.id=l.item AND r.last_offer=l.id AND r.enabled
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=wire
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=workspace
        WHERE l.model=requested_model AND l.public_origin=origin FOR SHARE OF r;
    -- A repeat still finds its original ID when the offer is no longer listed.
    RETURN QUERY SELECT x.*,oid,v FROM relay_hosted.reserve_text(origin,oid,kid,proof,op,body_tag,claim_tag,
        requested_model,input_bytes,output_cap,wants_stream) x;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_published_text(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,claim_tag bytea,
    requested_model text,input_bytes integer,output_cap integer,wants_stream boolean)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint)
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'responses')
$$;

CREATE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model')
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
        ORDER BY l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        WHERE q.workspace_id=space AND l.public_origin=origin) END FROM authorized
$$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_text_models(origin text,provider uuid,binding bytea,token bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('model',l.model,'publisher',m.publisher,
        'protocol',i.wire_api,'revision',l.revision::text,'effective_at_s',floor(extract(epoch FROM l.created_at))::bigint,
        'rates',relay_hosted.text_rates(o)) || CASE WHEN p.id IS NOT NULL THEN jsonb_build_object(
            'scheduled_change',jsonb_build_object('action',CASE WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,
                'rates',p.rates,'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint))
            ELSE '{}'::jsonb END || CASE WHEN applied.id IS NOT NULL THEN jsonb_build_object(
                'price_publication',jsonb_build_object('revision',(applied.basis_revision+1)::text,
                    'effective_at_s',floor(extract(epoch FROM applied.effective_at))::bigint))
            ELSE '{}'::jsonb END ORDER BY m.display_index),'[]')
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        JOIN relay_hosted.customer_catalog_listings(origin,space) l ON l.model=m.model AND l.scope_id=s.qualification_scope_ref
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        LEFT JOIN relay_hosted.text_publication_plans p ON (p.installation_id,p.model)=(h.id,l.model) AND p.resolution IS NULL
        LEFT JOIN relay_hosted.text_publication_plans applied ON applied.rates IS NOT NULL AND applied.id=(
            SELECT x.plan_id FROM relay_hosted.text_publication_revisions x WHERE (x.installation_id,x.model)=(h.id,l.model)
            ORDER BY x.revision DESC LIMIT 1)
        WHERE h.public_origin=origin);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_request_detail(origin text,tag bytea,target uuid)
RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE result jsonb;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT jsonb_build_object(
        'version',1,'as_of_ms',floor(extract(epoch FROM statement_timestamp())*1000)::bigint,
        'receipt',relay_hosted.usage_receipt(r),'workspace_id',r.workspace_id,'streaming',r.streaming,
        'protocol',coalesce(anchor.wire_api,'responses'),
        'issues',relay_hosted.owner_request_issues(r.execution,r.basis,r.closed_at IS NOT NULL,
            l.request_id IS NOT NULL,r.basis='provider_partial' AND r.charged>l.valued_micro_usd AND j.id IS NULL),
        'attempt',CASE WHEN r.claimed_at IS NOT NULL THEN jsonb_build_object(
            'id',r.attempt_id,'source_id',i.source_id,'purchase_revision',a.rate_revision::text,
            'valued_micro_usd',v.valued_micro_usd::text,'terminal',t.outcome)
            || CASE WHEN a.backup_policy_revision IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
                'backup',jsonb_build_object('policy_revision',a.backup_policy_revision::text,'observations',(
                    SELECT jsonb_agg(e.row->'observation' ORDER BY e.position)
                    FROM jsonb_array_elements(a.backup_exhaustion) WITH ORDINALITY e(row,position)
                ))) END END,
        'timeline',(SELECT jsonb_agg(jsonb_build_object('event',e.kind,
            'at_ms',floor(extract(epoch FROM e.at)*1000)::bigint) ORDER BY e.at,e.position)
            FROM (VALUES (1,'reserved',r.started_at),(2,'dispatch_permitted',r.claimed_at),
                (3,'terminal_observed',t.observed_at),(4,'terminal_applied',t.applied_at),
                (5,'hold_closed',r.closed_at),(6,'late_usage',l.observed_at),
                (7,'credit_posted',j.created_at)) e(position,kind,at) WHERE e.at IS NOT NULL),
        'diagnostics',coalesce(d.events,'[]'),
        'diagnostic_coverage',CASE WHEN d.events IS NULL THEN 'unavailable' ELSE 'partial' END
    ) INTO result FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_inventory anchor ON anchor.id=o.inventory_id
    LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
    LEFT JOIN relay_hosted.text_purchase_results v ON v.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_terminal_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
    LEFT JOIN relay_hosted.journal_transactions j ON j.request_id=r.id AND j.operation_kind='request_credit'
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(relay_hosted.request_diagnostic_payload(d,k) ORDER BY d.sequence) AS events
        FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
        WHERE d.request_id=r.id AND d.expires_at>statement_timestamp()
    ) d ON true WHERE r.id=target;
    RETURN coalesce(result,'{"error":"not_found"}');
END $$;

REVOKE ALL ON FUNCTION relay_hosted.text_compatible_supply(uuid,text,integer,integer,integer,integer,integer,boolean,text),
    relay_hosted.reserve_published_text(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,text),
    relay_hosted.key_text_catalog(text,uuid,bytea) FROM PUBLIC;
