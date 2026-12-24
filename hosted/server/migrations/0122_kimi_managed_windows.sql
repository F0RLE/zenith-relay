-- The managed Kimi reader also reports rounded ratios. Accept only its
-- three shared, dated windows. A ratio cannot assert confirmed exhaustion.
DO $migration$
DECLARE
    target regprocedure:='relay_hosted.record_included_quota(uuid,uuid,jsonb,jsonb,timestamptz)'::regprocedure;
    original text:=pg_get_functiondef(target);
    pattern text:=$m$ELSIF w->>'model' IS NOT NULL OR w->>'unit' IS DISTINCT FROM 'credits'$m$;
BEGIN
    IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected Kimi quota contract';
    END IF;
    EXECUTE replace(original,pattern,$m$ELSIF w->>'unit'='basis_points' THEN
            IF w->>'model' IS NOT NULL OR w->>'limit'<>'10000' OR w->>'resetAtMs' IS NULL
                OR (CASE w->>'periodSeconds'
                    WHEN '18000' THEN w->'attribution' =
                        '{"origin":"subscription_usage","funding":"included","period":"rolling"}'::jsonb
                    WHEN '604800' THEN w->'attribution' =
                        '{"origin":"subscription_usage","funding":"included","period":"fixed"}'::jsonb
                    ELSE w->>'periodSeconds' IS NULL AND w->'attribution' =
                        '{"origin":"subscription_usage","funding":"included","period":"fixed","bucket":"month-total"}'::jsonb
                    END) IS NOT TRUE THEN RETURN; END IF;
        $m$||pattern);
END $migration$;
