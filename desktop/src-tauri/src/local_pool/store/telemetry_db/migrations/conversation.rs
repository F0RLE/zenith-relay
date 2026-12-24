// A view over retained sends, not a second history store. Never count the
// separate request completion projection or an attempt rejected before send.
pub(super) const MIGRATION_051: &str = r#"
BEGIN IMMEDIATE;
CREATE VIEW conversation_turns AS
WITH raw AS (
    SELECT a.rowid AS send_order, a.created_at, a.request_id, a.attempt, a.local_key_id,
           a.source_id, a.account_id, a.resolved_model AS model, a.wire_api AS client_wire,
           a.cached_input_tokens, a.cache_write_input_tokens AS cache_write_tokens,
           a.ttft_ms AS first_token_ms, coalesce(a.routing_json,d.data_json) AS routing
    FROM request_attempts a LEFT JOIN usage_diagnostics d ON d.id=a.routing_diagnostics_id
    WHERE a.attempt>0 AND a.diagnostics_pruned=0
), measured AS (
    SELECT *, CASE WHEN json_valid(routing) THEN json_extract(routing,'$.transport') END AS t
    FROM raw
), bodies AS (
    SELECT send_order, created_at, request_id, attempt, local_key_id, source_id, account_id,
           model, client_wire, cached_input_tokens, cache_write_tokens, first_token_ms,
           json_extract(t,'$.conversationTag') AS dialog_tag,
           json_extract(t,'$.processEpoch') AS process_epoch,
           coalesce(json_extract(t,'$.requestPreparation.conversion.to'),client_wire) AS upstream_wire,
           json_extract(t,'$.requestPayload.contentEncoding') AS encoding,
           json_extract(t,'$.requestPayload.jsonBytes') AS uncompressed_bytes,
           json_extract(t,'$.requestPayload.bodyBytes') AS body_bytes,
           json_extract(t,'$.requestPayload.plainRetryBytes') AS plain_retry_bytes,
           CASE WHEN json_extract(t,'$.requestPayload.mode')='continuation' THEN 'delta'
                WHEN json_extract(t,'$.requestPayload.restoredHistory')=1
                  OR json_extract(t,'$.requestPreparation.nativeReplay')=1
                  OR json_extract(t,'$.requestPreparation.conversion.restoredNativeTurns')>0
                  OR json_extract(t,'$.requestPayload.socketMaterializedTurns')>0 THEN 'replay'
                WHEN json_extract(t,'$.requestPayload.mode')='full' THEN 'full' END AS delivery
    FROM measured
), observed AS (
    SELECT *, min(send_order) OVER (PARTITION BY local_key_id,dialog_tag,request_id) AS turn_start
    FROM bodies WHERE length(dialog_tag)=64 AND body_bytes>0
)
SELECT observed.*,
       dense_rank() OVER (PARTITION BY local_key_id,dialog_tag ORDER BY turn_start) AS observed_turn,
       CASE WHEN lag(send_order) OVER sends IS NOT NULL THEN
           (account_id IS NOT lag(account_id) OVER sends OR source_id IS NOT lag(source_id) OVER sends)
       END AS source_changed,
       process_epoch<>lag(process_epoch) OVER sends AS worker_changed,
       1+(plain_retry_bytes IS NOT NULL) AS physical_sends,
       body_bytes+coalesce(plain_retry_bytes,0) AS total_body_bytes
FROM observed WINDOW sends AS (PARTITION BY local_key_id,dialog_tag ORDER BY turn_start,attempt);
PRAGMA user_version = 51;
COMMIT;
"#;
