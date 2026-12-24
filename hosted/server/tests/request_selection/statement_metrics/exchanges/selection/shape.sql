-- Compare just the items and any new envelope keys. A value is shared only
-- when present and identical in every row, including explicit JSON null.
WITH candidates AS MATERIALIZED (
    SELECT item,n FROM jsonb_array_elements($1::jsonb) WITH ORDINALITY x(item,n)
), repeated AS (
    SELECT nested,key,value
    FROM candidates CROSS JOIN LATERAL (VALUES
        (false,item - ARRAY['item','source','account']),
        (true,CASE WHEN jsonb_typeof(item->'account')='object'
            THEN (item->'account') - 'physical' ELSE '{}'::jsonb END)
    ) sections(nested,fields)
    CROSS JOIN LATERAL jsonb_each(fields)
    GROUP BY nested,key,value HAVING count(*)=jsonb_array_length($1)
), variants AS (
    SELECT kind,
        coalesce(jsonb_object_agg(key,value) FILTER (WHERE NOT nested
            AND (kind<>'offer' OR key IN ('model','input_bytes'))),'{}') AS common,
        coalesce(jsonb_object_agg(key,value) FILTER (WHERE nested AND kind='policy'),'{}') AS policy
    FROM (VALUES ('offer'),('route'),('policy')) v(kind) LEFT JOIN repeated ON true
    GROUP BY kind
), encoded AS (
    SELECT kind,jsonb_build_object('common',common,'items',(
        SELECT jsonb_agg(CASE WHEN policy='{}' THEN rest
            ELSE jsonb_set(rest,'{account}',(rest->'account') - ARRAY(SELECT jsonb_object_keys(policy)))
            END ORDER BY n)
        FROM candidates CROSS JOIN LATERAL (
            SELECT item - ARRAY(SELECT jsonb_object_keys(common)) AS rest
        ) r
    )) || CASE WHEN policy='{}' THEN '{}'::jsonb ELSE jsonb_build_object('policy',policy) END AS body
    FROM variants
)
SELECT 'full',octet_length($1::jsonb::text),true
UNION ALL
SELECT kind,octet_length(body::text),(
    SELECT jsonb_agg((body->'common') || CASE WHEN body ? 'policy'
        THEN jsonb_set(item,'{account}',(body->'policy') || (item->'account'))
        ELSE item END ORDER BY n)
    FROM jsonb_array_elements(body->'items') WITH ORDINALITY x(item,n)
)=$1::jsonb FROM encoded;
