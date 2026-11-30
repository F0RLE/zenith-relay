-- Keep the transport inside the hold's existing reconciliation window.
CREATE FUNCTION relay_hosted.text_stream_window(rid uuid,aid uuid,kid uuid,tag bytea)
RETURNS bigint LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT greatest(0,floor(extract(epoch FROM (r.close_by-statement_timestamp()))*1000)::bigint)
    FROM relay_hosted.text_requests r
    WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=($1,$2,$3,$4)
        AND r.streaming AND r.execution='reserved' AND r.claim_by>statement_timestamp()
$$;

REVOKE ALL ON FUNCTION relay_hosted.text_stream_window(uuid,uuid,uuid,bytea) FROM PUBLIC;
