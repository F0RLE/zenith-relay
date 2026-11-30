CREATE OR REPLACE FUNCTION relay_hosted.owner_connections(origin text,tag bytea,after_id uuid,inventory_view text)
RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid;
BEGIN
    IF inventory_view IS NULL OR inventory_view NOT IN ('all','api','trash')
        OR relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    RETURN (SELECT jsonb_set(page,'{items}',(SELECT coalesce(jsonb_agg(item||jsonb_build_object('serving',serving)
        ||CASE WHEN d.changed_at IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
            'trashed_at_ms',floor(extract(epoch FROM d.changed_at)*1000)::bigint) END
        ||CASE WHEN w.source_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
            'label',w.label,'endpoint',w.endpoint,'declared_models',w.models) END
        ||CASE WHEN c.source_id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('observed_catalog',jsonb_strip_nulls(
            jsonb_build_object('models',c.models,'revision',c.revision::text,
                'observed_at_ms',floor(extract(epoch FROM c.observed_at)*1000)::bigint,
                'changes',CASE WHEN c.changed_at IS NOT NULL THEN jsonb_build_object(
                    'at_ms',floor(extract(epoch FROM c.changed_at)*1000)::bigint,'added',c.added,'removed',c.removed) END))) END
        ||CASE WHEN j.failed_at IS NOT NULL THEN '{"catalog_refresh_failed":true}'::jsonb ELSE '{}'::jsonb END
        ORDER BY n),'[]'::jsonb)
        FROM jsonb_array_elements(page->'items') WITH ORDINALITY AS rows(item,n)
        CROSS JOIN LATERAL relay_hosted.source_serving_view(iid,(item->>'id')::uuid) AS v(serving)
        LEFT JOIN relay_hosted.source_serving_changes d
            ON serving->>'state'='trashed' AND d.action='trash'
            AND (d.installation_id,d.source_id,d.revision)=(iid,(item->>'id')::uuid,(serving->>'revision')::bigint)
        LEFT JOIN relay_hosted.web_source_intakes w
            ON (w.installation_id,w.source_id)=(iid,(item->>'id')::uuid) AND w.committed_at IS NOT NULL
        LEFT JOIN LATERAL relay_hosted.catalog_refresh_routes(iid,ARRAY[w.source_id]) r ON serving->>'state'='enabled'
        LEFT JOIN relay_hosted.web_source_catalogs c ON (c.installation_id,c.source_id)=(iid,r.source_id)
            AND c.expires_at>statement_timestamp()
            AND (c.scope_id,c.provider_revision,c.proxy_revision,c.uses_proxy,c.source_revision,c.authorization_epoch)
                =((r.binding->>'scope')::uuid,(r.binding->>'provider_revision')::bigint,(r.binding->>'proxy_revision')::bigint,
                    (r.binding->>'uses_proxy')::boolean,(r.binding->>'source_revision')::bigint,(r.binding->>'authorization_epoch')::bigint)
        LEFT JOIN relay_hosted.web_catalog_schedule j ON (j.installation_id,j.source_id,j.binding)=(iid,r.source_id,r.binding)
            AND j.failed_at>coalesce(c.observed_at,'-infinity'::timestamptz)))
        FROM relay_hosted.connection_page(iid,after_id,inventory_view) page);
END $$;
