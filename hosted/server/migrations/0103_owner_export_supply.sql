-- Export the immutable admission boundary and the claimed inventory kind.
-- Never infer historical credentials or quota from today's editable source.
-- Keep the interactive owner list, receipt and customer projections unchanged.
DO $migration$
DECLARE
    original text := pg_get_functiondef(
        'relay_hosted.owner_request_history(text,bytea,integer,bigint,bigint,relay_hosted.owner_request_filter,uuid,boolean,boolean)'::regprocedure);
    revised text;
BEGIN
    revised := replace(original, 'i.source_id,i.source_label,r.execution,r.accounting,',
        'i.source_id,i.source_label,r.execution,r.accounting,r.account_only,
            CASE WHEN i.id IS NOT NULL THEN i.local_source IS NOT NULL END AS claimed_account,');
    IF revised=original THEN RAISE EXCEPTION 'unexpected owner history selection'; END IF;
    original := revised;
    revised := replace(original,
        'relay_hosted.owner_request_detail(origin,tag,n.id) ORDER BY n.position',
        $sql$relay_hosted.owner_request_detail(origin,tag,n.id)
                || jsonb_build_object('account_only',n.account_only,'claimed_account',n.claimed_account)
                ORDER BY n.position$sql$);
    IF revised=original THEN RAISE EXCEPTION 'unexpected owner history export'; END IF;
    EXECUTE revised;
END $migration$;
