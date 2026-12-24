-- Materialize inputs once so both projections read identical rows and UUIDs.
CREATE TEMP TABLE sample_routes (
    n integer PRIMARY KEY, binding relay_hosted.text_supply_binding,
    physical uuid, policy jsonb, occupied bigint
);

CREATE FUNCTION pg_temp.seed_routes(size integer, variation integer) RETURNS void
LANGUAGE sql AS $$
    TRUNCATE pg_temp.sample_routes;
    INSERT INTO pg_temp.sample_routes SELECT n,
        jsonb_populate_record(NULL::relay_hosted.text_supply_binding, jsonb_build_object(
            'id',gen_random_uuid(),'source_id',gen_random_uuid(),'model','scale-1',
            'base_url','https://127.0.0.1:12345/v1',
            'provider_revision',CASE variation WHEN 3 THEN 1+n%2 WHEN 4 THEN 1+n ELSE 1 END,
            'proxy_revision',0,'uses_proxy',false,'rate_revision',1)),
        gen_random_uuid(),
        jsonb_build_object('mode','automatic','slots',1,'weight',1,'windows','{}'::jsonb,
            'limits','{}'::jsonb,'priority',CASE WHEN variation=2 THEN n ELSE 0 END),
        CASE WHEN variation=1 THEN n%2 ELSE 0 END
    FROM generate_series(0,size-1) n;
    ANALYZE pg_temp.sample_routes;
$$;

CREATE FUNCTION pg_temp.sample_items() RETURNS jsonb LANGUAGE sql AS $$
    SELECT jsonb_agg(relay_hosted.text_quote_item(
        binding,1000,0,false,0,false,false,NULL,physical,policy,occupied) ORDER BY n)
    FROM pg_temp.sample_routes
$$;

-- This fixture has no conversion, grants or API routes. Cost, busy, input
-- and route priority are fixed above. Keep every account policy per row.
CREATE FUNCTION pg_temp.early_project(packed boolean, OUT body text, OUT elapsed_us bigint)
LANGUAGE plpgsql AS $$
DECLARE
    started timestamptz := clock_timestamp();
    sample relay_hosted.text_supply_binding;
BEGIN
    IF packed THEN
        SELECT (binding).* INTO STRICT sample FROM pg_temp.sample_routes WHERE n=0;
        WITH rows AS MATERIALIZED (
            SELECT *, n>0 AND
                ((binding).model,(binding).base_url,(binding).provider_revision,
                 (binding).proxy_revision,(binding).uses_proxy,(binding).direct_ipv4,(binding).rate_revision)
                IS NOT DISTINCT FROM
                (sample.model,sample.base_url,sample.provider_revision,sample.proxy_revision,
                 sample.uses_proxy,sample.direct_ipv4,sample.rate_revision) AS copy
            FROM pg_temp.sample_routes
        )
        SELECT jsonb_build_object(
            'full',jsonb_agg(relay_hosted.text_quote_item(
                binding,1000,0,false,0,false,false,NULL,physical,policy,occupied)
                ORDER BY n) FILTER (WHERE NOT copy),
            'ids',jsonb_agg(CASE WHEN copy THEN jsonb_build_array(
                (binding).id,(binding).source_id,physical,occupied,policy) END ORDER BY n)
        )::text INTO body FROM rows;
    ELSE
        body := pg_temp.sample_items()::text;
    END IF;
    elapsed_us := (extract(epoch FROM clock_timestamp()-started)*1000000)::bigint;
END $$;

-- Only the three UUIDs can differ on a copy. Keep exceptions in original
-- order as complete Route objects. Never infer equality from the model.
CREATE FUNCTION pg_temp.project(items jsonb, packed boolean, OUT body text, OUT elapsed_us bigint)
LANGUAGE plpgsql AS $$
DECLARE
    started timestamptz := clock_timestamp();
    sample jsonb;
BEGIN
    IF packed THEN
        sample := ((items->0) - ARRAY['item','source']) #- '{account,physical}';
        WITH rows AS MATERIALIZED (
            SELECT item,n,n>1 AND ((item - ARRAY['item','source']) #- '{account,physical}')=sample AS copy
            FROM jsonb_array_elements(items) WITH ORDINALITY t(item,n)
        )
        SELECT jsonb_build_object(
            'full',jsonb_agg(item ORDER BY n) FILTER (WHERE NOT copy),
            'ids',jsonb_agg(CASE WHEN copy THEN jsonb_build_array(
                item->'item',item->'source',item#>'{account,physical}') END ORDER BY n)
        )::text INTO body FROM rows;
    ELSE
        body := items::text;
    END IF;
    elapsed_us := (extract(epoch FROM clock_timestamp()-started)*1000000)::bigint;
END $$;
