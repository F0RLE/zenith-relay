-- The vault's grant tag disappears on revocation. Capture the funding
-- class at the physical claim, never by looking up today's credentials
-- while exporting history. The sealed attempt already prevents rewrites.
CREATE TYPE relay_hosted.included_evidence AS ENUM ('grant','subscription_usage');
ALTER TABLE relay_hosted.text_purchase_attempts
    ADD COLUMN included_evidence relay_hosted.included_evidence;

DO $migration$
DECLARE
    claim regprocedure:='relay_hosted.claim_bound_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint)'::regprocedure;
    history regprocedure:='relay_hosted.owner_request_history(text,bytea,integer,bigint,bigint,relay_hosted.owner_request_filter,uuid,boolean,boolean)'::regprocedure;
    target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN
        SELECT * FROM (VALUES
          (claim,'backup_policy_revision,backup_exhaustion)',
           'backup_policy_revision,backup_exhaustion,included_evidence)'),
          (claim,'END,exhaustion);',
           $m$END,exhaustion,(
               SELECT (CASE WHEN EXISTS(
                   SELECT FROM relay_hosted.source_grant_quota q
                   WHERE (q.installation_id,q.connection_id,q.provider_revision)=(installation,src,p.provider_revision)
                     AND (q.observation->>'observedAtMs')::bigint>extract(epoch FROM stamp)*1000-900000
                     AND EXISTS(SELECT FROM jsonb_array_elements(q.observation->'windows') w
                         WHERE w#>>'{attribution,origin}'='subscription_usage'
                           AND (w->>'remaining')::numeric>0
                           AND (w->>'resetAtMs' IS NULL OR (w->>'resetAtMs')::bigint>extract(epoch FROM stamp)*1000))
               ) THEN 'subscription_usage' ELSE 'grant' END)::relay_hosted.included_evidence
               FROM relay_hosted.source_grant_capacity g
               WHERE (g.installation_id,g.connection_id)=(installation,src) AND g.included));$m$),
          (history,'CASE WHEN i.id IS NOT NULL THEN i.local_source IS NOT NULL END AS claimed_account,',
           $m$CASE WHEN i.local_source IS NOT NULL OR a.included_evidence IS NOT NULL THEN true
                 WHEN i.id IS NOT NULL AND NOT r.account_only THEN false END AS claimed_account,
            a.included_evidence,$m$),
          (history,$m$'claimed_account',n.claimed_account)$m$,
           $m$'claimed_account',n.claimed_account,'included_evidence',n.included_evidence)$m$)
        ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected grant evidence contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
