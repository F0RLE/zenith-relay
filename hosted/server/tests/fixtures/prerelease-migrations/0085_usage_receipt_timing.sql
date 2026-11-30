CREATE OR REPLACE FUNCTION relay_hosted.usage_receipt(r relay_hosted.text_requests)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT relay_hosted.text_receipt(r) || jsonb_build_object(
        'started_at_ms',floor(extract(epoch FROM r.started_at)*1000)::bigint,'usage_quality',CASE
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
