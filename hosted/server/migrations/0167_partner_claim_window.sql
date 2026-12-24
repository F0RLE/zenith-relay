-- The rotation engine still selects the candidate. Only the locked purchase
-- claim spends a slot; there is no second scheduler or minute reservation.
CREATE TABLE relay_hosted.partner_claim_windows (
    installation_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    claims timestamptz[] NOT NULL CHECK (cardinality(claims) BETWEEN 1 AND 30),
    PRIMARY KEY (installation_id,connection_id),
    FOREIGN KEY (installation_id,connection_id)
        REFERENCES relay_hosted.source_grant_capacity ON DELETE CASCADE
);
REVOKE ALL ON relay_hosted.partner_claim_windows FROM PUBLIC;

CREATE FUNCTION relay_hosted.partner_minute_limit(endpoint text)
    RETURNS integer LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT CASE WHEN endpoint IN (
        'https://cloudcode-pa.googleapis.com/v1internal:generateContent',
        'https://server.codeium.com/exa.api_server_pb.ApiServerService/GetChatMessage'
    ) THEN 15 ELSE 30 END
$$;
REVOKE ALL ON FUNCTION relay_hosted.partner_minute_limit(text) FROM PUBLIC;

-- Called after acquiring text-source and validating the locked reservation.
-- A source, not the inventory item, model, worker or tariff, owns the window.
CREATE FUNCTION relay_hosted.take_partner_minute(iid uuid, src uuid, endpoint text, stamp timestamptz)
    RETURNS boolean LANGUAGE plpgsql VOLATILE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE recent timestamptz[];
BEGIN
    SELECT ARRAY(SELECT t FROM unnest(w.claims) AS t WHERE t > stamp - interval '60 seconds')
    INTO recent FROM relay_hosted.partner_claim_windows w
    WHERE (w.installation_id,w.connection_id)=(iid,src) FOR UPDATE;
    IF NOT FOUND THEN
        INSERT INTO relay_hosted.partner_claim_windows VALUES (iid,src,ARRAY[stamp]);
    ELSIF cardinality(recent)>=relay_hosted.partner_minute_limit(endpoint) THEN
        RETURN false;
    ELSE
        UPDATE relay_hosted.partner_claim_windows SET claims=array_append(recent,stamp)
        WHERE (installation_id,connection_id)=(iid,src);
    END IF;
    RETURN true;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.take_partner_minute(uuid,uuid,text,timestamptz) FROM PUBLIC;

-- Keep the request's reserved -> dispatched transition and purchase unique.
-- A duplicate acknowledgement cannot re-enter the reserved section. A failed
-- purchase rolls back the minute write together with the dispatch.
CREATE OR REPLACE FUNCTION relay_hosted.claim_bound_text_candidate(origin text, rid uuid, aid uuid, space uuid, kid uuid,
    src uuid, model text, auth_rev bigint, tariff_rev bigint, bound bigint, tag bytea, input_cap integer,
    output_cap integer, inventory uuid, purchase_rev bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE proof bytea; o relay_hosted.text_offers; req relay_hosted.text_requests; p relay_hosted.text_supply_binding;
    stamp timestamptz; key_expires timestamptz; purchase_bound bigint; state text; installation uuid;
    policy relay_hosted.text_supply_policies; exhaustion jsonb; is_thread boolean; evidence relay_hosted.included_evidence;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' THEN RETURN 'denied'; END IF;
    SELECT x.* INTO o FROM relay_hosted.text_offers x JOIN relay_hosted.text_requests r ON r.offer_id=x.id
        WHERE r.id=rid AND r.attempt_id=aid AND r.workspace_id=space AND r.key_id=kid;
    IF NOT FOUND OR (o.model,o.revision,o.max_input_bytes)<>(model,tariff_rev,input_cap) THEN RETURN 'denied'; END IF;
    SELECT k.verifier,k.expires_at INTO proof,key_expires FROM relay_hosted.customer_keys k WHERE k.id=kid AND k.workspace_id=space;
    IF proof IS NULL OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM space THEN RETURN 'denied'; END IF;
    SELECT s.installation_id INTO installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id AND s.admission_epoch=auth_rev;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM FROM relay_hosted.text_model_rules r WHERE r.id=inventory AND r.admitted AND r.purchase_revision=purchase_rev FOR SHARE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT * INTO req FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.workspace_id,r.key_id,r.offer_id,r.held,r.send_tag,r.output_bound)
            =(rid,aid,space,kid,o.id,bound,tag,output_cap) AND r.authority_epoch=auth_rev AND r.execution='reserved'
            AND EXISTS(SELECT FROM relay_hosted.text_supply_members(r,o) m WHERE m.item=inventory
                AND (m.rate_revision IS NULL OR m.rate_revision=purchase_rev)) FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-account:'||a.capacity_key::text,0))
        FROM relay_hosted.local_account_sources a WHERE a.source_id=src AND a.capacity_key IS NOT NULL;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||space::text,0));
    stamp:=clock_timestamp();
    SELECT * INTO p FROM relay_hosted.text_request_api_supply(req,o,stamp,src) x
        WHERE x.id=inventory AND x.source_id=src AND x.rate_revision=purchase_rev;
    IF NOT FOUND OR req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp) THEN RETURN 'denied'; END IF;
    is_thread:=p.base_url LIKE '%/v1/messages'
        AND EXISTS(SELECT FROM relay_hosted.text_message_threads t WHERE t.request_id=rid);
    purchase_bound:=relay_hosted.text_request_purchase_bound(p,req,stamp);
    state:=relay_hosted.text_source_state(src,p.model,purchase_bound,stamp);
    IF state='busy' THEN RETURN 'busy'; END IF;
    IF state IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    IF relay_hosted.text_workspace_dispatch_full(space)
        OR relay_hosted.text_dispatch_preceded(origin,req,src,installation,stamp) THEN RETURN 'busy'; END IF;
    stamp:=clock_timestamp();
    IF req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp)
        OR ((req.cache_policy<>0 OR req.websocket_features IS NOT NULL OR is_thread) AND
            relay_hosted.text_request_purchase_bound(p,req,stamp) IS DISTINCT FROM purchase_bound)
        OR relay_hosted.text_source_state(src,p.model,purchase_bound,stamp) IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    policy:=relay_hosted.current_text_supply_policy(o.scope_id,o.model);
    IF policy.primary_kind='subscription' THEN
        IF req.cache_policy<>0 OR req.websocket_features IS NOT NULL OR is_thread THEN RETURN 'denied'; END IF;
        exhaustion:=relay_hosted.text_subscription_exhaustion(o.id,req.streaming,stamp);
        IF exhaustion IS NULL THEN RETURN 'denied'; END IF;
    END IF;
    evidence:=relay_hosted.text_claim_evidence(installation,src,p.provider_revision,p.model,stamp);
    IF evidence IN ('grant','subscription_usage','provider_counter') THEN
        IF NOT relay_hosted.take_partner_minute(installation,src,p.base_url,stamp)
            THEN RETURN 'busy'; END IF;
    END IF;
    UPDATE relay_hosted.text_requests SET execution='dispatched',claimed_at=stamp,dispatch_wait_until=NULL WHERE id=rid;
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd,
        backup_policy_revision,backup_exhaustion,included_evidence)
    VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound,
        CASE WHEN exhaustion IS NOT NULL THEN policy.revision END,exhaustion,evidence);
    RETURN 'claimed';
END $$;
