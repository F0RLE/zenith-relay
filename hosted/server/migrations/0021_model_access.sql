CREATE TABLE relay_hosted.text_pool_model_access (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    model text COLLATE "C" NOT NULL CHECK (model ~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'),
    enabled boolean NOT NULL,
    revision bigint NOT NULL CHECK (revision>0),
    PRIMARY KEY(installation_id,model)
);

CREATE FUNCTION relay_hosted.text_pool_model_enabled(scope uuid, requested text) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce((SELECT a.enabled FROM relay_hosted.configuration_revisions q
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=q.id
        JOIN relay_hosted.text_pool_model_access a ON a.installation_id=s.installation_id
        WHERE q.id=scope AND a.model=requested),true)
$$;

CREATE FUNCTION relay_hosted.change_text_pool_model_access(origin text, tag bytea, requested text,
    expected bigint, allow boolean) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control; current_access relay_hosted.text_pool_model_access;
BEGIN
    IF expected NOT BETWEEN 0 AND 9223372036854775806 OR requested COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        THEN RETURN '{"error":"invalid"}'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h
        ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' OR NOT (EXISTS(SELECT FROM relay_hosted.text_inventory i
        WHERE i.scope_id=ctl.qualification_scope_ref AND i.model=requested)
        OR EXISTS(SELECT FROM relay_hosted.text_offers o JOIN relay_hosted.image_generation_offers a ON a.offer_id=o.id
            WHERE o.scope_id=ctl.qualification_scope_ref AND o.model=requested))
        THEN RETURN '{"error":"conflict"}'; END IF;
    -- The same fence is taken by reserve and by the final send claim.
    PERFORM pg_advisory_xact_lock(relay_hosted.text_supply_lock_key(ctl.qualification_scope_ref,requested));
    IF sess.expires_at<=clock_timestamp() OR sess.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN NULL; END IF;
    SELECT a.* INTO current_access FROM relay_hosted.text_pool_model_access a
        WHERE a.installation_id=ctl.installation_id AND a.model=requested;
    IF coalesce(current_access.revision,0)<>expected THEN
        IF current_access.revision=expected+1 AND current_access.enabled=allow THEN
            RETURN jsonb_build_object('enabled',allow,'revision',current_access.revision::text);
        END IF;
        RETURN '{"error":"conflict"}';
    END IF;
    IF coalesce(current_access.enabled,true) IS DISTINCT FROM allow THEN
        INSERT INTO relay_hosted.text_pool_model_access(installation_id,model,enabled,revision)
            VALUES(ctl.installation_id,requested,allow,expected+1)
            ON CONFLICT (installation_id,model) DO UPDATE SET enabled=excluded.enabled,revision=excluded.revision
            RETURNING * INTO current_access;
    END IF;
    RETURN jsonb_build_object('enabled',allow,'revision',coalesce(current_access.revision,0)::text);
END $$;

CREATE OR REPLACE VIEW relay_hosted.active_text_listings AS
SELECT h.public_origin,r.id AS item,o.id,o.scope_id,o.source_id,o.provider_revision,
    o.base_url,o.model,o.revision,o.max_input_bytes,o.max_output_tokens,o.tokens_per_byte,
    o.overhead_tokens,o.input_rate,o.cached_rate,o.output_rate,o.close_after_s,o.created_at,
    o.inventory_id,o.sale_review_revision
FROM relay_hosted.text_model_rules r
JOIN relay_hosted.text_offers o ON o.id=r.last_offer AND o.inventory_id=r.id
JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.mode='qualification'
JOIN relay_hosted.installations h ON h.id=s.installation_id
WHERE r.enabled AND r.admitted
    AND relay_hosted.text_pool_model_enabled(o.scope_id,o.model)
    AND NOT relay_hosted.model_publication_due(h.id,o.model,false,clock_timestamp())
    AND EXISTS(SELECT FROM relay_hosted.text_offer_supply(o))
    AND CASE WHEN (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
        THEN relay_hosted.text_offer_has_subscription(o.id,statement_timestamp()) ELSE true END;

CREATE OR REPLACE FUNCTION relay_hosted.owner_text_rules(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('id',i.id,'model',i.model,
        'source_id',i.source_id,'source',i.source_label,'proxy',i.uses_proxy,
        'serving',relay_hosted.source_serving_view(h.id,i.source_id),
        'revision',r.revision::text,'admitted',r.admitted AND current_binding.active,'enabled',r.enabled,
        'pool_access',jsonb_build_object('enabled',coalesce(a.enabled,true),'revision',coalesce(a.revision,0)::text),
        'ready',c.id IS NOT NULL AND NOT relay_hosted.text_inventory_fenced(i.id),
        'supply_ready',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) p WHERE p.rate_revision IS NOT NULL),
        'purchase',CASE WHEN p.item IS NOT NULL AND current_binding.active THEN
            jsonb_build_object('input',p.input_rate::text,'cached',p.cached_rate::text,'output',p.output_rate::text) END,
        'source_markup',jsonb_build_object('revision',coalesce(m.revision,0)::text,'percent',m.percent::text),
        'sale_rule',jsonb_build_object('revision',coalesce(q.revision,0)::text,'mode',coalesce(q.mode,'fixed'),
            'percent',q.percent::text,'stale',q.inputs IS NOT NULL AND q.inputs<>relay_hosted.text_price_inputs(i,q.mode='api_default'),
            'below_cost',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,false) cost WHERE
                (draft.rates->>'input')::numeric<cost.input_rate OR (draft.rates->>'cached')::numeric<cost.cached_rate
                OR (draft.rates->>'output')::numeric<cost.output_rate)),
        'draft',draft.rates,'effective',CASE WHEN l.id IS NOT NULL THEN relay_hosted.text_rates(o) END)
        ORDER BY i.model,i.source_label,i.id),'[]') FROM relay_hosted.text_inventory i
        JOIN relay_hosted.text_model_rules r ON r.id=i.id JOIN relay_hosted.service_control s ON s.qualification_scope_ref=i.scope_id
        JOIN relay_hosted.installations h ON h.id=s.installation_id AND h.public_origin=origin
        LEFT JOIN relay_hosted.text_pool_model_access a ON (a.installation_id,a.model)=(h.id,i.model)
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(h.id,i.source_id)
        LEFT JOIN relay_hosted.current_text_inventory c ON c.id=i.id LEFT JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        LEFT JOIN relay_hosted.active_text_listings l ON l.id=o.id
        LEFT JOIN relay_hosted.text_purchase_rates p ON p.item=i.id AND p.revision=r.purchase_revision
        LEFT JOIN relay_hosted.latest_text_source_markup m ON m.source_id=i.source_id
        LEFT JOIN relay_hosted.latest_text_sale_review q ON q.scope_id=i.scope_id AND q.model=i.model
        CROSS JOIN LATERAL (SELECT coalesce(q.rates,r.draft) AS rates) draft
        CROSS JOIN LATERAL (SELECT i.inventory_epoch=coalesce(v.inventory_epoch,0) AS active) current_binding
        WHERE current_binding.active OR r.enabled);
END $$;

ALTER TABLE relay_hosted.customer_keys
    ADD COLUMN allowed_models text[] COLLATE "C",
    ADD COLUMN requested_models text[] COLLATE "C",
    ADD COLUMN model_policy_revision bigint NOT NULL DEFAULT 0 CHECK (model_policy_revision>=0);

CREATE FUNCTION relay_hosted.key_allows_model(kid uuid, requested text) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.customer_keys k WHERE k.id=kid
        AND (k.allowed_models IS NULL OR requested=ANY(k.allowed_models)))
$$;

CREATE FUNCTION relay_hosted.valid_key_models(models text[]) RETURNS boolean
    LANGUAGE sql IMMUTABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT models IS NULL OR (cardinality(models) BETWEEN 1 AND 128 AND array_ndims(models)=1
        AND cardinality(models)=(SELECT count(DISTINCT model COLLATE "C") FROM unnest(models) x(model))
        AND NOT EXISTS (SELECT FROM unnest(models) x(model) WHERE model COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'))
$$;

ALTER TABLE relay_hosted.customer_keys
    ADD CONSTRAINT customer_key_valid_models CHECK (relay_hosted.valid_key_models(allowed_models)),
    ADD CONSTRAINT customer_key_valid_requested_models CHECK (relay_hosted.valid_key_models(requested_models));

CREATE FUNCTION relay_hosted.key_model_choices(origin text, scope uuid) RETURNS SETOF text
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT model COLLATE "C" FROM relay_hosted.text_status_publications
        WHERE public_origin=origin AND scope_id=scope
    UNION
    SELECT o.model FROM relay_hosted.live_image_offers(origin,statement_timestamp()) a
        JOIN relay_hosted.text_offers o ON o.id=a.offer_id
        WHERE o.scope_id=scope
$$;

CREATE FUNCTION relay_hosted.read_customer_key_models(origin text, provider uuid, binding bytea, token bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT jsonb_build_object('items',coalesce(jsonb_agg(model ORDER BY model COLLATE "C"),'[]'))
        FROM relay_hosted.key_model_choices(origin,ss.scope_id) model);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_summary(k relay_hosted.customer_keys, scope uuid) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT jsonb_build_object('id',k.id,'operation_id',k.issue_operation,'name',k.label,
        'prefix','rlk_'||left(replace(k.id::text,'-',''),12),'replaces_key_id',k.replaces,
        'expires_at_s',floor(extract(epoch FROM k.expires_at))::bigint,
        'allowed_models',k.allowed_models,'model_policy_revision',k.model_policy_revision::text,
        'last_request_at_s',(SELECT floor(extract(epoch FROM r.started_at))::bigint
            FROM relay_hosted.text_requests r WHERE r.workspace_id=k.workspace_id AND r.key_id=k.id
            ORDER BY r.started_at DESC LIMIT 1),
        'status',CASE WHEN k.revoked_at IS NOT NULL OR NOT EXISTS(
            SELECT FROM relay_hosted.workspaces w JOIN relay_hosted.users u ON u.id=w.owner_user_id
            WHERE w.id=k.workspace_id AND u.authorization_epoch=k.user_epoch) THEN 'revoked'
            WHEN k.scope_id<>scope OR k.expires_at<=statement_timestamp() THEN 'expired'
            WHEN k.paused_at IS NOT NULL THEN 'paused' ELSE 'active' END)
$$;

CREATE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea, models text[])
    RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys;
    until_at timestamptz; stamp timestamptz; runtime boolean; chosen text[]; effective_models text[];
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF NOT relay_hosted.valid_key_models(models) OR (original IS NOT NULL AND models IS NOT NULL) THEN
        outcome:='models'; RETURN NEXT; RETURN;
    END IF;
    IF models IS NOT NULL THEN
        chosen:=ARRAY(SELECT m FROM unnest(models) m ORDER BY m COLLATE "C");
    END IF;
    SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.issue_operation=op;
    IF FOUND THEN
        IF k.label=name AND k.replaces IS NOT DISTINCT FROM original AND k.requested_expiry IS NOT DISTINCT FROM requested
            AND k.requested_models IS NOT DISTINCT FROM chosen THEN
            outcome:='existing'; summary:=relay_hosted.key_summary(k,ss.scope_id);
        ELSE outcome:='conflict'; END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    IF relay_hosted.customer_api_enabled(origin) IS NOT TRUE THEN outcome:='api_disabled'; RETURN NEXT; RETURN; END IF;
    SELECT r.expires_at,r.reason_code='initialize_runtime' INTO STRICT until_at,runtime
        FROM relay_hosted.configuration_revisions r WHERE r.id=ss.scope_id;
    IF original IS NOT NULL THEN
        SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=original;
        IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
        IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
            OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
            outcome:='conflict'; RETURN NEXT; RETURN;
        END IF;
        until_at:=least(until_at,k.expires_at);
        effective_models:=k.allowed_models;
    ELSE
        IF EXISTS (SELECT FROM unnest(chosen) m WHERE NOT EXISTS (
            SELECT FROM relay_hosted.key_model_choices(origin,ss.scope_id) a WHERE a=m COLLATE "C"))
            THEN outcome:='models'; RETURN NEXT; RETURN; END IF;
        effective_models:=chosen;
    END IF;
    stamp:=clock_timestamp();
    IF runtime THEN until_at:=least(until_at,stamp+interval '365 days'); END IF;
    IF requested IS NOT NULL THEN
        IF requested<=extract(epoch FROM stamp) OR requested>extract(epoch FROM until_at) THEN
            outcome:='expiry'; RETURN NEXT; RETURN;
        END IF;
        until_at:=to_timestamp(requested);
    END IF;
    IF until_at<=stamp THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.scope_id=ss.scope_id
        AND x.user_epoch=ss.user_epoch AND (NOT runtime OR x.created_at>stamp-interval '24 hours'
            OR (x.revoked_at IS NULL AND x.expires_at>stamp)))>=32 THEN
        outcome:='limit'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,replaces,requested_expiry,verifier,
        user_epoch,installation_epoch,created_at,expires_at,allowed_models,requested_models)
        VALUES(new_id,ss.workspace_id,ss.scope_id,op,name,original,requested,new_verifier,
            ss.user_epoch,ss.installation_epoch,stamp,until_at,effective_models,chosen) RETURNING * INTO k;
    outcome:='issued'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;

-- Keep the existing issuer contract, including restriction inheritance on reissue.
CREATE OR REPLACE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea) RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT * FROM relay_hosted.issue_customer_key($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULL)
$$;

CREATE FUNCTION relay_hosted.change_customer_key_models(origin text, provider uuid, binding bytea, token bytea,
    kid uuid, expected bigint, models text[]) RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys; chosen text[];
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806 OR NOT relay_hosted.valid_key_models(models)
        THEN outcome:='models'; RETURN NEXT; RETURN; END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    SELECT x.* INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=kid FOR NO KEY UPDATE;
    IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
    IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
        OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
        outcome:='conflict'; RETURN NEXT; RETURN;
    END IF;
    IF models IS NOT NULL THEN chosen:=ARRAY(SELECT m FROM unnest(models) m ORDER BY m COLLATE "C"); END IF;
    IF k.model_policy_revision<>expected AND NOT (k.model_policy_revision=expected+1 AND k.allowed_models IS NOT DISTINCT FROM chosen)
        THEN outcome:='conflict'; RETURN NEXT; RETURN; END IF;
    IF k.allowed_models IS DISTINCT FROM chosen THEN
        IF EXISTS(SELECT FROM unnest(chosen) m WHERE NOT coalesce(m COLLATE "C"=ANY(k.allowed_models),false)
            AND NOT EXISTS(SELECT FROM relay_hosted.key_model_choices(origin,ss.scope_id) a WHERE a=m COLLATE "C"))
            THEN outcome:='models'; RETURN NEXT; RETURN; END IF;
        UPDATE relay_hosted.customer_keys x SET allowed_models=chosen,model_policy_revision=expected+1
            WHERE x.id=kid RETURNING x.* INTO k;
    END IF;
    outcome:='updated'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.lock_text_authority(origin text, oid uuid, kid uuid, proof bytea) RETURNS uuid
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid; until_at timestamptz; offer_scope uuid; offer_model text;
BEGIN
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT least(k.expires_at,q.expires_at),o.scope_id,o.model INTO until_at,offer_scope,offer_model
    FROM relay_hosted.customer_keys k JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id
    JOIN relay_hosted.text_offers o ON o.id=oid AND o.scope_id=q.id
    JOIN relay_hosted.text_model_rules r ON r.id=o.inventory_id AND o.revision>=r.first_live_revision
    WHERE k.id=kid AND k.workspace_id=space AND k.verifier=proof AND k.revoked_at IS NULL
        AND (k.allowed_models IS NULL OR o.model=ANY(k.allowed_models))
        AND r.admitted AND r.enabled FOR SHARE OF k,r;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(offer_scope,offer_model));
    IF until_at<=clock_timestamp() OR NOT relay_hosted.text_pool_model_enabled(offer_scope,offer_model)
        OR NOT EXISTS(SELECT FROM relay_hosted.text_offers o
            CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) p WHERE o.id=oid) THEN RETURN NULL; END IF;
    IF (relay_hosted.current_text_supply_policy(offer_scope,offer_model)).primary_kind='subscription'
        AND NOT relay_hosted.text_offer_has_subscription(oid,clock_timestamp()) THEN RETURN NULL; END IF;
    RETURN space;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text, kid uuid, proof bytea, websocket_enabled boolean) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
    AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space),
    display AS MATERIALIZED (
        SELECT m.model,m.display_index FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        WHERE h.public_origin=origin
    )
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model',
            'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens)
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
            || CASE WHEN c.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write',c.terms) END
            || CASE WHEN w.profiles IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('websocket',w.profiles) END
            || CASE WHEN g.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cached_contents',g.terms) END
            || CASE WHEN m.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('message_threads',m.terms) END
            || CASE WHEN i.wire_api IN ('responses','messages','gemini') AND relay_hosted.customer_effects_open(o.scope_id)
                AND EXISTS(SELECT FROM relay_hosted.text_count_supply(o,space,statement_timestamp()))
                THEN '{"count_tokens":true}'::jsonb ELSE '{}'::jsonb END
        ORDER BY d.display_index NULLS LAST,l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        LEFT JOIN display d ON d.model=l.model
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        CROSS JOIN LATERAL (SELECT CASE WHEN $4 AND i.wire_api='responses'
            THEN relay_hosted.text_websocket_catalog(o,space) END AS profiles) w
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='gemini' THEN relay_hosted.gemini_cache_catalog(o,space) END AS terms) g
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='messages' THEN relay_hosted.message_thread_catalog(o,space) END AS terms) m
        WHERE q.workspace_id=space AND l.public_origin=origin AND relay_hosted.key_allows_model(kid,l.model)) END FROM authorized
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text, kid uuid, proof bytea) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model')
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
            || CASE WHEN c.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write',c.terms) END
        ORDER BY l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        WHERE q.workspace_id=space AND l.public_origin=origin AND relay_hosted.key_allows_model(kid,l.model)) END FROM authorized
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_request_api_supply(r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources FROM (SELECT 1) singleton
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE coalesce(p.revision,0)=(r).supply_policy_revision
            AND relay_hosted.text_pool_model_enabled((o).scope_id,(o).model)
            AND relay_hosted.key_allows_model((r).key_id,(o).model)
            AND CASE WHEN p.primary_kind='subscription' THEN (r).websocket_features IS NULL
                AND cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s
    WHERE s.id=ANY(coalesce((r).supply_items,ARRAY[(o).inventory_id]))
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_continuation_inputs c
            WHERE c.request_id=(r).id AND (c.item<>s.id OR NOT EXISTS(
                SELECT FROM relay_hosted.gemini_continuation_bindings b
                WHERE (b.parent_id,b.key_id)=(c.parent_id,(r).key_id) AND NOT b.ambiguous AND b.expires_at>$3)))
        AND ((r).websocket_features IS NOT NULL OR NOT (r).streaming OR
            EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.live_image_offers(origin text, stamp timestamptz) RETURNS SETOF relay_hosted.image_generation_offers
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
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
        AND relay_hosted.text_pool_model_enabled(o.scope_id,o.model)
        AND a.inventory_epoch=coalesce(v.inventory_epoch,0) AND NOT coalesce(v.paused,false)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
            WHERE (b.installation_id,b.source_id,b.model)=(h.id,o.source_id,o.model))
        AND relay_hosted.text_source_matches(h.id,o.source_id,o.provider_revision,a.proxy_revision,a.uses_proxy)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_fences f WHERE f.offer_id=o.id)
        AND (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c
            WHERE c.source_id=o.source_id ORDER BY c.revision DESC LIMIT 1)>=a.purchase_bound_micro_usd
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_image_catalog(origin text, kid uuid, proof bytea, image_action text, image_preset text) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(jsonb_agg(jsonb_strip_nulls(jsonb_build_object('id',o.model,'object','model',
        'price_micro_usd_per_image',a.price_micro_usd::text,'tariff_revision',o.revision::text,
        'preset',a.preset,'width',a.width,'height',a.height)) ORDER BY o.model),'[]'::jsonb)
    FROM relay_hosted.live_image_offers($1,statement_timestamp()) a JOIN relay_hosted.text_offers o ON o.id=a.offer_id
    WHERE a.action=$4 AND a.preset=$5 AND relay_hosted.key_allows_model($2,o.model)
    HAVING relay_hosted.qualified_key_workspace($1,$2,$3) IS NOT NULL
$$;

CREATE OR REPLACE FUNCTION relay_hosted.plan_image_request(origin text, kid uuid, proof bytea, op bytea, body_tag bytea, model_id text, image_action text, image_preset text) RETURNS jsonb
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE w uuid; plan jsonb;
BEGIN
    w:=relay_hosted.qualified_key_workspace(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    plan:=relay_hosted.image_generation_repeat(w,kid,op,body_tag);
    IF plan IS NOT NULL THEN RETURN plan; END IF;
    IF NOT relay_hosted.key_allows_model(kid,model_id) THEN RETURN '{"result":"unoffered"}'; END IF;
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

CREATE OR REPLACE FUNCTION relay_hosted.claim_image_request(origin text, kid uuid, proof bytea, op bytea, body_tag bytea, send_tag bytea, selected uuid, bytes integer, image_action text) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE w uuid; bal bigint; stamp timestamptz; live_until timestamptz; rev bigint; iid uuid;
    o relay_hosted.text_offers; a relay_hosted.image_generation_offers; r relay_hosted.text_requests;
    prior jsonb; source_state text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR bytes NOT BETWEEN 1 AND 8000
        OR octet_length(op)<>32 OR octet_length(body_tag)<>32 OR octet_length(send_tag)<>32
        OR image_action NOT IN ('generate','edit')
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
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=x.id WHERE x.id=selected AND f.action=image_action;
    IF NOT FOUND OR NOT relay_hosted.key_allows_model(kid,o.model) THEN RETURN '{"result":"unoffered"}'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(o.scope_id,o.model));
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

CREATE FUNCTION relay_hosted.public_model_status(origin text, allowed_models text[]) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH latest AS (
        SELECT date_bin(interval '30 minutes',statement_timestamp(),timestamptz '2000-01-01 00:00:00+00') AS until
    )
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
        'model',p.model,'state',CASE WHEN a.enabled IS FALSE THEN 'paused' ELSE coalesce(s.state,'unknown') END,
        'observed_until_ms',CASE WHEN a.enabled IS NOT FALSE AND s.state IS NOT NULL
            THEN (extract(epoch FROM l.until)*1000)::bigint END)
        ORDER BY array_position(allowed_models,p.model)),'[]'))
    FROM relay_hosted.text_status_publications p
    JOIN relay_hosted.installations h ON h.public_origin=p.public_origin
    JOIN LATERAL (SELECT r.enabled FROM relay_hosted.text_publication_revisions r
        WHERE (r.installation_id,r.model)=(h.id,p.model) ORDER BY r.revision DESC LIMIT 1) offer ON offer.enabled
    CROSS JOIN latest l
    LEFT JOIN relay_hosted.text_pool_model_access a ON (a.installation_id,a.model)=(h.id,p.model)
    LEFT JOIN relay_hosted.model_status_observations s ON s.publication_id=p.publication
        AND s.slot_at=l.until-interval '30 minutes' AND s.slot_at>=p.published_at
    WHERE p.public_origin=origin AND cardinality(allowed_models)<=64 AND p.model=ANY(allowed_models)
$$;

REVOKE ALL ON FUNCTION relay_hosted.text_pool_model_enabled(uuid,text),
    relay_hosted.change_text_pool_model_access(text,bytea,text,bigint,boolean),
    relay_hosted.public_model_status(text,text[]),
    relay_hosted.key_allows_model(uuid,text),
    relay_hosted.valid_key_models(text[]),
    relay_hosted.key_model_choices(text,uuid),
    relay_hosted.read_customer_key_models(text,uuid,bytea,bytea),
    relay_hosted.issue_customer_key(text,uuid,bytea,bytea,uuid,text,uuid,bigint,uuid,bytea,text[]),
    relay_hosted.change_customer_key_models(text,uuid,bytea,bytea,uuid,bigint,text[]) FROM PUBLIC;
