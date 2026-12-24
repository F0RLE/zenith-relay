-- Compare the announced retail terms with their pinned publication, never
-- the latest offer, a supplier quote or a customer's current catalog.
CREATE OR REPLACE FUNCTION relay_hosted.model_notice_fields(n relay_hosted.service_notices)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE WHEN (n).suspended_model IS NOT NULL THEN jsonb_build_object('suspended_model',(n).suspended_model)
        ELSE coalesce((SELECT jsonb_build_object('model_change',jsonb_build_object(
            'model',p.model,
            'action',CASE WHEN (n).publication_event<>'announced' THEN 'cancel'
                WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,
            'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint,
            'rates',CASE WHEN (n).publication_event='announced' THEN p.rates END)
            || CASE WHEN (n).publication_event='announced' AND p.rates IS NOT NULL AND i.id IS NOT NULL
                THEN jsonb_build_object('protocol',i.wire_api,'previous_terms',relay_hosted.text_offer_terms(o),
                    'terms',coalesce(p.terms,relay_hosted.text_offer_terms(o)||p.rates),
                    'applied',p.resolution IS NOT DISTINCT FROM 'applied')
                ELSE '{}'::jsonb END)
        FROM relay_hosted.text_publication_plans p
        LEFT JOIN relay_hosted.text_publication_revisions r
            ON (r.installation_id,r.model,r.revision)=(p.installation_id,p.model,p.basis_revision)
        LEFT JOIN relay_hosted.text_offers o ON o.id=r.terms_offer_id
        LEFT JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
        WHERE p.id=(n).publication_plan_id),'{}'::jsonb) END
$$;
