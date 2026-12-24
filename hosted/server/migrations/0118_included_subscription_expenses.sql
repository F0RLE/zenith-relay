-- One owner choice per sealed subscription, not one per model, protocol or
-- token revision. This projection is private to the existing owner functions.
CREATE VIEW relay_hosted.included_expense_accounts AS
    SELECT g.installation_id,g.connection_id AS id,w.label
    FROM relay_hosted.source_grant_capacity g
    JOIN relay_hosted.connection_secret_slots s
        ON (s.installation_id,s.connection_id,s.purpose)=(g.installation_id,g.connection_id,'provider')
    JOIN relay_hosted.web_source_intakes w
        ON (w.installation_id,w.source_id)=(g.installation_id,g.connection_id)
    LEFT JOIN relay_hosted.source_serving v
        ON (v.installation_id,v.source_id)=(g.installation_id,g.connection_id)
    WHERE g.included AND s.generation IS NOT NULL AND w.committed_at IS NOT NULL
        AND w.edit_target IS NULL AND coalesce(v.action,'') NOT IN ('trash','remove');
REVOKE ALL ON relay_hosted.included_expense_accounts FROM PUBLIC;

-- Keep the owner session checks, local account authority, and exact operation
-- replay after revocation. A credential alone never creates a financial event.
DO $migration$
DECLARE
    read_fn text:=pg_get_functiondef('relay_hosted.owner_economics(text,bytea,date)'::regprocedure);
    save_fn text:=pg_get_functiondef(
        'relay_hosted.record_subscription_expense(text,bytea,uuid,date,bigint,uuid,boolean)'::regprocedure);
    projection constant text:=$m$SELECT totals||jsonb_build_object($m$;
    check_account constant text:='IF account IS NULL OR known_account IS TRUE THEN';
BEGIN
    IF array_length(string_to_array(read_fn,projection),1) IS DISTINCT FROM 2
        OR array_length(string_to_array(save_fn,check_account),1) IS DISTINCT FROM 2 THEN
        RAISE EXCEPTION 'unexpected subscription expense contract';
    END IF;
    EXECUTE replace(read_fn,projection,projection||$m$
        'accounts',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'id',a.id,'label',a.label,'cost',NULL) ORDER BY a.label,a.id)
            FROM relay_hosted.included_expense_accounts a WHERE a.installation_id=iid),'[]'),$m$);
    EXECUTE replace(save_fn,check_account,$m$IF account IS NULL OR known_account IS TRUE OR EXISTS(
        SELECT FROM relay_hosted.included_expense_accounts a
        WHERE (a.installation_id,a.id)=(iid,account)) THEN$m$);
END $migration$;
