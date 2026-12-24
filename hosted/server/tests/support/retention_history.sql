-- Rows from the old 30-day capture writer. Ages are hours, not local dates.
-- The last row represents a still unresolved operation, not a new admission.
WITH cases AS (
    SELECT age,statement_timestamp()-make_interval(hours=>age) AS stamp
    FROM unnest(ARRAY[167,168,719,720,9600,9601]) age
), receipt AS (
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,
        send_tag,input_bound,output_bound,held,started_at,claim_by,close_by,execution,accounting,closed_at,basis,charged)
    SELECT k.workspace_id,k.id,o.id,1,sha256(int4send(c.age)),sha256(int4send(1)),sha256(int4send(2)),
        1000,100,0,c.stamp,c.stamp+interval '30 seconds',c.stamp+interval '65 seconds',
        CASE WHEN c.age=9601 THEN 'reserved' ELSE 'failed' END,
        CASE WHEN c.age=9601 THEN 'held' ELSE 'released' END,
        CASE WHEN c.age<>9601 THEN c.stamp END,
        CASE WHEN c.age<>9601 THEN 'not_sent' END,CASE WHEN c.age<>9601 THEN 0 END
    FROM cases c CROSS JOIN relay_hosted.customer_keys k CROSS JOIN
        (SELECT id FROM relay_hosted.text_offers ORDER BY id LIMIT 1) o
    RETURNING id,started_at
), summary AS (
    INSERT INTO relay_hosted.request_diagnostics(slot,sequence,request_id,code,observed_at,expires_at)
    SELECT row_number() OVER (ORDER BY id),row_number() OVER (ORDER BY id),id,
        'hosted_dispatch_unavailable',started_at,started_at+interval '720 hours'
    FROM receipt
), capture AS (
    INSERT INTO relay_hosted.diagnostic_sessions(operation_id,request_id,origin,reason,started_at,
        expires_at,ended_at,stop_reason,max_events,max_bytes,max_rate,consumed_events)
    SELECT gen_random_uuid(),r.id,i.public_origin,'request_timing',r.started_at,r.started_at+interval '1 minute',
        r.started_at+interval '1 minute','expired',8,1024,4,1
    FROM receipt r CROSS JOIN relay_hosted.installations i
    WHERE r.started_at>statement_timestamp()-interval '200 hours'
    RETURNING id,request_id,started_at
)
INSERT INTO relay_hosted.diagnostic_capture_events(session_id,request_id,sequence,code,occurred_ms,recorded_at,expires_at)
SELECT id,request_id,1,'first_stream_frame',relay_hosted.capture_millis(started_at),started_at,
    started_at+interval '720 hours' FROM capture;
