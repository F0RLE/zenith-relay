-- Only a worker with a recent measured hit takes this path. Keep the original
-- bound for the budget gate, dispatch claim and settlement.
CREATE FUNCTION relay_hosted.request_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea,
    warm_item uuid, price_revision bigint, prior_reads bigint
) RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE
    choices jsonb;
    idx integer;
    sized integer;
    outputs integer;
    terms jsonb;
    estimate bigint;
BEGIN
    choices := relay_hosted.request_text_candidates(origin,rid,aid,kid,tag);
    IF choices IS NULL OR choices->>'mode'<>'automatic' OR prior_reads<=0 THEN
        RETURN choices;
    END IF;
    SELECT ordinality-1 INTO idx FROM jsonb_array_elements(choices->'items') WITH ORDINALITY c
    WHERE c.value->>'item'=warm_item::text AND c.value->>'rate_revision'=price_revision::text
        AND c.value->>'busy'='false';
    IF idx IS NULL THEN RETURN choices; END IF;

    SELECT r.input_bound,r.output_bound,relay_hosted.text_purchase_terms(p)
        INTO sized,outputs,terms
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(warm_item,price_revision)
    JOIN relay_hosted.text_inventory i ON i.id=p.item
    WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=(rid,aid,kid,tag)
        AND i.wire_api='responses' AND r.cache_policy=0 AND r.websocket_features IS NULL
        AND r.input_bound>=prior_reads;
    IF NOT FOUND THEN RETURN choices; END IF;

    -- Keep the largest estimate across reachable context bands. Never assume
    -- more cached input than the previous successful response actually read.
    SELECT max(relay_hosted.text_cost_bound(n,outputs,(rates->>'input')::numeric,
        (rates->>'cached')::numeric,(rates->>'output')::numeric)
        - floor(least(n,prior_reads)*greatest(0,(rates->>'input')::numeric-(rates->>'cached')::numeric)))
    INTO estimate
    FROM (
        SELECT edge,least(sized,lead(edge) OVER (ORDER BY edge)) AS n
        FROM relay_hosted.text_price_edges(terms,'{}') edge
    ) bounds
    CROSS JOIN LATERAL (SELECT relay_hosted.text_price_at(terms,edge::bigint+1) AS rates) price
    WHERE edge=0 OR edge<sized;
    IF estimate IS NULL OR estimate<0 THEN RETURN choices; END IF;
    RETURN jsonb_set(choices,ARRAY['items',idx::text,'rank_cost'],to_jsonb(estimate));
END $$;
REVOKE ALL ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,uuid,bigint,bigint) FROM PUBLIC;
