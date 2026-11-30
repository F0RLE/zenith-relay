-- Join by the singleton keys so an un-analyzed database does not plan a large Cartesian product.
CREATE OR REPLACE FUNCTION relay_hosted.owner_checkout_builder(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT jsonb_build_object('revision',b.revision::text,'draft',b.draft,
        'editable',relay_hosted.local_checkout(origin),
        'checked_until_s',floor(extract(epoch FROM b.checked_until))::bigint,
        'eligible_count',CASE WHEN b.checked_until>statement_timestamp() THEN availability.eligible END,
        'methods_without_amounts',availability.omitted,
        'published_open_limit',p.open_limit,
        'adapters',CASE WHEN relay_hosted.local_checkout(origin) THEN coalesce((SELECT jsonb_agg(
            jsonb_build_object('id',a.binding_id,'label',a.label,'methods',a.methods) ORDER BY a.label,a.binding_id)
            FROM relay_hosted.checkout_adapter_profiles a),'[]') ELSE '[]' END,
        'published',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'id',m.id,'label',m.label,'fee_payer',m.fee_payer,'processing_fee_minor',m.fee_minor+m.merchant_fee_minor)
            ORDER BY m.position,m.id) FROM relay_hosted.checkout_methods m WHERE m.disabled_at IS NULL
            AND relay_hosted.local_checkout(origin)),'[]'))
        FROM relay_hosted.checkout_builder b JOIN relay_hosted.checkout_policy p USING (singleton)
        CROSS JOIN LATERAL (
            SELECT count(*) FILTER (WHERE m.eligible) eligible,
                coalesce(jsonb_agg(jsonb_build_object('binding_id',m.binding_id,'code',m.method_code)
                    ORDER BY m.display_order) FILTER (WHERE NOT m.eligible),'[]') omitted
            FROM relay_hosted.checkout_draft_methods(b.draft) m
        ) availability);
END $$;
