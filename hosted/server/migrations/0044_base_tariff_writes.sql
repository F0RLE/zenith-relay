ALTER FUNCTION relay_hosted.change_text_rule_internal(text,bytea,uuid,uuid,bigint,text,jsonb,bytea,bigint,bigint,boolean,boolean,bigint,boolean)
    RENAME TO change_base_text_rule_internal;

-- The old fixed-rate writer remains available for base quotes and exact
-- operation replays. Full tariffs use the revisioned supplier writer.
CREATE FUNCTION relay_hosted.change_text_rule_internal(origin text, tag bytea, item_id uuid, op uuid, rev bigint,
    act text, data jsonb, proof_credential bytea, proof_revision bigint, proof_counter bigint, proof_backup boolean,
    proof_eligible boolean, proof_deadline_ms bigint, preserve_cache_rates boolean) RETURNS text
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; i relay_hosted.text_inventory; ctl relay_hosted.service_control;
    base relay_hosted.text_offers; current_purchase relay_hosted.text_purchase_rates; result text; replay boolean;
BEGIN
    IF act='publish' OR (act='save' AND data?'purchase') THEN
        sess:=relay_hosted.lock_owner_payment_session(origin,tag);
        IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('text-rule-operation:'||op::text,0));
        replay:=EXISTS(SELECT FROM relay_hosted.text_rule_changes r WHERE r.operation=op);
        IF NOT replay THEN
            SELECT s.* INTO ctl FROM relay_hosted.service_control s
                JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin;
            SELECT * INTO i FROM relay_hosted.text_inventory x WHERE x.id=item_id AND x.scope_id=ctl.qualification_scope_ref;
            IF i.id IS NOT NULL THEN
                PERFORM pg_advisory_xact_lock_shared(98653249,1);
                PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||i.scope_id::text||':'||i.model,0));
                IF act='publish' THEN
                    SELECT o.* INTO base FROM relay_hosted.text_offers o WHERE o.id=coalesce(
                        (SELECT p.terms_offer_id FROM relay_hosted.text_publication_revisions p
                            WHERE (p.installation_id,p.model)=(ctl.installation_id,i.model) ORDER BY p.revision DESC LIMIT 1),
                        (SELECT r.last_offer FROM relay_hosted.text_model_rules r WHERE r.id=item_id));
                    IF EXISTS(SELECT FROM relay_hosted.text_publication_plans p
                        WHERE (p.installation_id,p.model)=(ctl.installation_id,i.model) AND p.resolution IS NULL)
                        THEN RETURN 'plan_pending'; END IF;
                    IF base.context_bands<>'[]' OR (NOT preserve_cache_rates AND (
                        EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c WHERE c.offer_id=base.id)
                        OR EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates c WHERE c.offer_id=base.id)))
                        OR EXISTS(SELECT FROM relay_hosted.latest_text_sale_review q JOIN relay_hosted.text_supplier_choices c
                            ON (c.scope_id,c.model,c.review_revision)=(q.scope_id,q.model,q.revision)
                            WHERE (q.scope_id,q.model)=(i.scope_id,i.model))
                        THEN RETURN 'review_stale'; END IF;
                ELSE
                    SELECT p.* INTO current_purchase FROM relay_hosted.text_model_rules r
                        JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(r.id,r.purchase_revision) WHERE r.id=item_id;
                    IF current_purchase.context_bands<>'[]' OR EXISTS(SELECT FROM relay_hosted.text_cache_purchase_rates c
                        WHERE (c.item,c.revision)=(current_purchase.item,current_purchase.revision))
                        OR EXISTS(SELECT FROM relay_hosted.gemini_cache_purchase_rates c
                            WHERE (c.item,c.revision)=(current_purchase.item,current_purchase.revision))
                        THEN RETURN 'review_stale'; END IF;
                END IF;
            END IF;
        END IF;
    END IF;
    result:=relay_hosted.change_base_text_rule_internal(origin,tag,item_id,op,rev,act,data,proof_credential,proof_revision,
        proof_counter,proof_backup,proof_eligible,proof_deadline_ms,preserve_cache_rates);
    IF act='publish' AND NOT replay AND result='applied' AND NOT EXISTS(
        SELECT FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        CROSS JOIN LATERAL relay_hosted.affordable_text_offer_supply(o) s WHERE r.id=item_id
    ) THEN
        RAISE EXCEPTION USING ERRCODE='RH009', MESSAGE='below_cost';
    END IF;
    RETURN result;
EXCEPTION WHEN SQLSTATE 'RH009' THEN
    RETURN SQLERRM;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.change_text_rule_internal(text,bytea,uuid,uuid,bigint,text,jsonb,bytea,bigint,bigint,boolean,boolean,bigint,boolean) FROM PUBLIC;
