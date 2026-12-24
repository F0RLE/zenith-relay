-- Keep the base pair and its marker for older clients. Only the active
-- retail input/output pair, never supplier or cache terms, is public.
CREATE OR REPLACE FUNCTION relay_hosted.public_text_models(origin text)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'model',c.model,'publisher',c.publisher,'revision',c.revision::text,
        'effective_at_s',floor(extract(epoch FROM c.recorded_at))::bigint,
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
    FROM relay_hosted.public_text_catalog($1) c JOIN relay_hosted.text_offers o ON o.id=c.offer_id
    WHERE c.listed
$$;
