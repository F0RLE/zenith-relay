CREATE OR REPLACE FUNCTION relay_hosted.key_text_count_route(origin text,kid uuid,proof bytea,wire text,model_id text,
    input_len integer,chosen uuid,chosen_revision bigint)
RETURNS jsonb LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; o relay_hosted.text_offers; p relay_hosted.text_supply_binding; stamp timestamptz;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' THEN RETURN '{"result":"unavailable"}'; END IF;
    w:=relay_hosted.qualified_key_workspace(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    IF wire IS NULL OR wire NOT IN ('responses','messages','gemini') OR input_len IS NULL OR input_len<1 THEN
        RETURN '{"result":"unoffered"}';
    END IF;
    SELECT f.* INTO o FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_offers f ON f.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=w
        JOIN relay_hosted.text_inventory i ON i.id=l.item AND i.wire_api=wire
        WHERE (l.public_origin,l.model)=(origin,model_id);
    IF NOT FOUND OR NOT relay_hosted.customer_effects_open(o.scope_id) THEN RETURN '{"result":"unoffered"}'; END IF;
    IF input_len>o.max_input_bytes THEN RETURN '{"result":"too_large"}'; END IF;

    stamp:=clock_timestamp();
    SELECT x.* INTO p FROM relay_hosted.text_count_supply(o,w,stamp) x
        LEFT JOIN relay_hosted.text_count_pacing b ON (b.dimension,b.id)=('source',x.source_id)
        WHERE chosen IS NULL OR (x.id,x.rate_revision)=(chosen,chosen_revision)
        ORDER BY b.next_at NULLS FIRST,x.id LIMIT 1;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_count_pacing b WHERE
        ((b.dimension,b.id)=('source',p.source_id) OR (b.dimension,b.id)=('workspace',w))
        AND b.next_at>stamp) THEN RETURN '{"result":"busy"}'; END IF;
    IF chosen IS NULL THEN
        RETURN jsonb_build_object('result','route','item',p.id,'source',p.source_id,'endpoint',p.base_url,
            'provider_revision',p.provider_revision,'proxy_revision',p.proxy_revision,'uses_proxy',p.uses_proxy,
            'direct_ipv4',host(p.direct_ipv4),'rate_revision',p.rate_revision);
    END IF;

    -- Commit the send permit only after vault lookup and another authority check.
    IF relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM w THEN
        IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w THEN
            RETURN '{"result":"denied"}';
        END IF;
        RETURN '{"result":"unoffered"}';
    END IF;
    PERFORM FROM relay_hosted.text_model_rules r
        WHERE (r.id,r.purchase_revision)=(chosen,chosen_revision) AND r.admitted FOR SHARE;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    IF NOT pg_try_advisory_xact_lock_shared(hashtextextended('text-source:'||p.source_id::text,0))
        OR NOT pg_try_advisory_xact_lock(hashtextextended('text-count-workspace:'||w::text,0))
        OR NOT pg_try_advisory_xact_lock(hashtextextended('text-count-source:'||p.source_id::text,0))
        THEN RETURN '{"result":"busy"}'; END IF;
    stamp:=clock_timestamp();
    IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        OR NOT EXISTS(SELECT FROM relay_hosted.customer_keys k WHERE k.id=kid AND k.expires_at>stamp)
        THEN RETURN '{"result":"denied"}'; END IF;
    IF NOT relay_hosted.customer_effects_open(o.scope_id)
        OR NOT EXISTS(SELECT FROM relay_hosted.active_text_listings l WHERE (l.id,l.public_origin)=(o.id,origin))
        OR NOT EXISTS(SELECT FROM relay_hosted.text_count_supply(o,w,stamp) x
            WHERE (x.id,x.rate_revision)=(chosen,chosen_revision))
        THEN RETURN '{"result":"unoffered"}'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_count_pacing b WHERE
        ((b.dimension,b.id)=('source',p.source_id) OR (b.dimension,b.id)=('workspace',w))
        AND b.next_at>stamp) THEN RETURN '{"result":"busy"}'; END IF;
    INSERT INTO relay_hosted.text_count_pacing(dimension,id,next_at)
        VALUES ('workspace',w,stamp+interval '1 second'),('source',p.source_id,stamp+interval '1 second')
        ON CONFLICT (dimension,id) DO UPDATE SET next_at=excluded.next_at;
    RETURN '{"result":"claimed"}';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea,websocket_enabled boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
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
        ORDER BY l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        CROSS JOIN LATERAL (SELECT CASE WHEN $4 AND i.wire_api='responses'
            THEN relay_hosted.text_websocket_catalog(o,space) END AS profiles) w
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='gemini' THEN relay_hosted.gemini_cache_catalog(o,space) END AS terms) g
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='messages' THEN relay_hosted.message_thread_catalog(o,space) END AS terms) m
        WHERE q.workspace_id=space AND l.public_origin=origin) END FROM authorized
$$;
