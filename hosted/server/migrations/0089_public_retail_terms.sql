-- The landing and customer catalog read the same active retail tariff.
-- Keep the input/output projections for clients that do not read terms.
CREATE OR REPLACE FUNCTION relay_hosted.public_text_models(origin text)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'model',c.model,'publisher',c.publisher,'revision',c.revision::text,
        'effective_at_s',floor(extract(epoch FROM c.recorded_at))::bigint,
        'protocol',i.wire_api,'terms',relay_hosted.text_offer_terms(o),
        'rates',jsonb_build_object('input',o.input_rate::text,'output',o.output_rate::text))
        || CASE WHEN o.context_bands<>'[]' THEN jsonb_build_object(
            'base_only',true,'bands',(
                SELECT jsonb_agg(jsonb_build_object(
                    'after',b->'after','rates',jsonb_build_object(
                        'input',coalesce(b#>>'{rates,input}',o.input_rate::text),
                        'output',coalesce(b#>>'{rates,output}',o.output_rate::text)))
                    ORDER BY n)
                FROM jsonb_array_elements(o.context_bands) WITH ORDINALITY AS band(b,n)
            )) ELSE '{}' END
        ORDER BY c.ordinal),'[]'::jsonb)
    FROM relay_hosted.public_text_catalog($1) c
    JOIN relay_hosted.text_offers o ON o.id=c.offer_id
    JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
    WHERE c.listed
$$;
