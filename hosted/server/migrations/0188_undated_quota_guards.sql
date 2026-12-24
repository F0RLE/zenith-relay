-- A missing counter must not clear a recent zero or extend its validity.
-- Use the original read time for both shared and model-scoped guards;
-- an actual provider reset still takes precedence over the freshness TTL.
DO $migration$
DECLARE
    meter regprocedure:='relay_hosted.record_included_quota(uuid,uuid,jsonb,jsonb,timestamptz)'::regprocedure;
    original text; pattern text; replacement text;
BEGIN
    original:=pg_get_functiondef(meter);
    FOR pattern,replacement IN
        SELECT * FROM (VALUES
            ($m$OR w->>'remaining'<>'0' OR w->>'resetAtMs' IS NULL))$m$,
             $m$OR w->>'remaining'<>'0'))$m$),
            ('coalesce(reset_ms,observed+900000)',
             $m$coalesce(reset_ms,coalesce((w->>'retainedAtMs')::bigint,observed)+900000)$m$),
            ($m$max(coalesce((win->>'resetAtMs')::bigint,observed+900000))$m$,
             $m$max(coalesce((win->>'resetAtMs')::bigint,coalesce((win->>'retainedAtMs')::bigint,observed)+900000))$m$)
        ) changes(before_text,after_text)
    LOOP
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected included quota guard contract: %',pattern;
        END IF;
        original:=replace(original,pattern,replacement);
    END LOOP;
    EXECUTE original;
END $migration$;
