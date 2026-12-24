-- Restore the account branches from 0094 alongside the adaptive workspace
-- checks from 0192. The controller schedules physical members of an image
-- pool; its published model and price are not a single paid API slot.
CREATE OR REPLACE FUNCTION relay_hosted.claim_image_request(origin text, kid uuid, proof bytea, op bytea, body_tag bytea, send_tag bytea, selected uuid, bytes integer, image_action text) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE w uuid; bal bigint; stamp timestamptz; live_until timestamptz; rev bigint; iid uuid;
    o relay_hosted.text_offers; a relay_hosted.image_generation_offers; r relay_hosted.text_requests;
    prior jsonb;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR bytes NOT BETWEEN 1 AND 8000
        OR octet_length(op)<>32 OR octet_length(body_tag)<>32 OR octet_length(send_tag)<>32
        OR image_action NOT IN ('generate','edit')
        THEN RETURN '{"result":"invalid"}'; END IF;
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    SELECT available_micro_usd INTO STRICT bal FROM relay_hosted.wallets WHERE workspace_id=w FOR NO KEY UPDATE;
    SELECT least(k.expires_at,q.expires_at),s.admission_epoch,s.installation_id INTO live_until,rev,iid
        FROM relay_hosted.customer_keys k JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=q.id
        WHERE k.id=kid AND k.workspace_id=w AND k.paused_at IS NULL AND k.revoked_at IS NULL FOR SHARE OF k;
    IF NOT FOUND OR live_until<=clock_timestamp() OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    prior:=relay_hosted.image_generation_repeat(w,kid,op,body_tag);
    IF prior IS NOT NULL THEN RETURN prior; END IF;
    SELECT x.* INTO o FROM relay_hosted.text_offers x
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=x.id WHERE x.id=selected AND f.action=image_action;
    IF NOT FOUND OR NOT relay_hosted.key_allows_model(kid,o.model) THEN RETURN '{"result":"unoffered"}'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(o.scope_id,o.model));
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('image-publication:'||o.scope_id::text||':'||o.model,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||o.source_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||w::text,0));
    stamp:=clock_timestamp();
    IF live_until<=stamp THEN RETURN '{"result":"denied"}'; END IF;
    SELECT f.* INTO a FROM relay_hosted.live_image_offers(origin,stamp) f WHERE f.offer_id=selected;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    IF bal<a.price_micro_usd THEN RETURN '{"result":"funds"}'; END IF;
    IF NOT a.account_pool THEN
        IF relay_hosted.text_source_state(o.source_id,o.model,a.purchase_bound_micro_usd,stamp) IS DISTINCT FROM 'ready'
            THEN RETURN '{"result":"capacity"}'; END IF;
    END IF;
    IF relay_hosted.text_workspace_dispatch_full(w) OR relay_hosted.text_reservation_wait(w) IS NULL
        THEN RETURN '{"result":"capacity"}'; END IF;

    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,claimed_at,execution,image_generation)
    VALUES(w,kid,selected,rev,op,body_tag,send_tag,bytes,0,a.price_micro_usd,stamp,stamp+interval '30 seconds',
        stamp+o.close_after_s*interval '1 second',stamp,'dispatched',true) RETURNING * INTO r;
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-r.held,reserved_micro_usd=reserved_micro_usd+r.held,
        revision=revision+1 WHERE workspace_id=w;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    IF NOT a.account_pool THEN
        PERFORM relay_hosted.reserve_image_purchase(r.id,iid,o.source_id,selected,a.purchase_bound_micro_usd,stamp);
    END IF;
    RETURN jsonb_build_object('result','claimed','rid',r.id);
END $$;
