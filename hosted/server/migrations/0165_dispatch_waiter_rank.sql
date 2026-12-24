-- Plan these lookups on each backend. Only plans are reusable: the
-- occupancy and the last dispatch still come from the caller's snapshot.
CREATE OR REPLACE FUNCTION relay_hosted.text_dispatch_rank(space uuid, queued_at timestamptz)
    RETURNS timestamptz LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN greatest(queued_at,(SELECT claimed_at FROM relay_hosted.text_requests
        WHERE workspace_id=space AND claimed_at IS NOT NULL ORDER BY claimed_at DESC LIMIT 1));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_workspace_dispatch_full(space uuid)
    RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN EXISTS(SELECT FROM relay_hosted.text_requests r
        WHERE r.workspace_id=space AND r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain') OFFSET 1);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_source_in_flight(src uuid)
    RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN EXISTS (
        SELECT FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
            AND coalesce(i.source_id,o.source_id)=src
    );
END $$;

-- As in 0080, compare only contenders for the same physical resource.
-- The uncorrelated subquery computes our rank once in the same statement
-- as the other ranks, even when several workspaces are waiting.
CREATE OR REPLACE FUNCTION relay_hosted.text_dispatch_preceded(
    origin text, req relay_hosted.text_requests, src uuid, installation uuid, stamp timestamptz)
    RETURNS boolean LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE physical uuid; available integer := 1;
BEGIN
    IF NOT EXISTS (SELECT FROM relay_hosted.text_requests w
        WHERE w.execution='reserved' AND w.dispatch_wait_until>stamp AND w.id<>req.id)
        THEN RETURN false; END IF;
    SELECT a.capacity_key,coalesce((p.policy->>'slots')::integer,1)
        INTO physical,available
        FROM relay_hosted.local_account_sources a
        JOIN relay_hosted.service_control c ON c.installation_id=a.installation_id
        LEFT JOIN relay_hosted.local_account_rotation p
            ON (p.scope_id,p.capacity_key)=(c.qualification_scope_ref,a.capacity_key)
        WHERE a.source_id=src AND a.installation_id=installation;
    IF physical IS NULL THEN
        available:=1;
    ELSIF available>1 THEN
        SELECT available-count(*) INTO available
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        JOIN relay_hosted.local_account_sources s ON s.source_id=coalesce(i.source_id,o.source_id)
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain') AND s.capacity_key=physical;
        IF available<=0 THEN RETURN true; END IF;
    END IF;
    RETURN EXISTS (
        SELECT FROM relay_hosted.text_requests w
        JOIN relay_hosted.text_offers o ON o.id=w.offer_id
        JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND rule.admitted
            AND o.revision>=rule.first_live_revision
        JOIN relay_hosted.customer_keys k ON k.id=w.key_id
        WHERE w.execution='reserved' AND w.dispatch_wait_until>stamp
            AND least(w.claim_by,k.expires_at)>stamp AND w.authority_epoch=req.authority_epoch
            AND CASE WHEN w.workspace_id=req.workspace_id THEN (w.started_at,w.id)<(req.started_at,req.id)
                ELSE (relay_hosted.text_dispatch_rank(w.workspace_id,w.started_at),w.workspace_id)
                    < ((SELECT relay_hosted.text_dispatch_rank(req.workspace_id,req.started_at)),req.workspace_id) END
            AND relay_hosted.qualified_key_workspace(origin,k.id,k.verifier)=w.workspace_id
            AND relay_hosted.key_allows_model(k.id,o.model)
            AND NOT relay_hosted.text_workspace_dispatch_full(w.workspace_id)
            AND NOT relay_hosted.model_publication_due(installation,o.model,true,stamp)
            AND EXISTS (SELECT FROM relay_hosted.text_request_api_supply(w,o,stamp) p
                WHERE (p.source_id=src OR (physical IS NOT NULL AND EXISTS (
                    SELECT FROM relay_hosted.local_account_sources a
                    WHERE a.source_id=p.source_id AND a.installation_id=installation AND a.capacity_key=physical)))
                    AND least(p.valid_until,p.scope_expires_at)>stamp
                    AND relay_hosted.text_source_state(p.source_id,p.model,
                        relay_hosted.text_request_purchase_bound(p,w,stamp),stamp)='ready')
        OFFSET available-1
    );
END $$;
