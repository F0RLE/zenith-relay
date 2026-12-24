-- Keep only the latest crossing per supplier item. A read acknowledgement
-- for an older event must not silence a subsequent price increase.
CREATE TABLE relay_hosted.supplier_cost_alerts (
    item uuid PRIMARY KEY REFERENCES relay_hosted.text_inventory(id),
    id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    published_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    read_at timestamptz
);
CREATE INDEX supplier_cost_inbox ON relay_hosted.supplier_cost_alerts(installation_id,published_at DESC,id DESC);

CREATE FUNCTION relay_hosted.alert_supplier_cost() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    INSERT INTO relay_hosted.supplier_cost_alerts(item,installation_id)
    SELECT NEW.id,s.installation_id
    FROM relay_hosted.service_control s
    JOIN relay_hosted.text_model_rules live ON live.scope_id=s.qualification_scope_ref AND live.enabled
    JOIN relay_hosted.text_offers o ON o.id=live.last_offer
    JOIN relay_hosted.text_inventory anchor ON anchor.id=o.inventory_id
    JOIN relay_hosted.text_inventory i ON i.id=NEW.id AND i.wire_api=anchor.wire_api
    JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(i.id,NEW.purchase_revision)
    LEFT JOIN relay_hosted.text_purchase_rates prev ON (prev.item,prev.revision)=(i.id,OLD.purchase_revision)
    WHERE (live.scope_id,live.model)=(NEW.scope_id,NEW.model)
        AND relay_hosted.text_pool_model_enabled(NEW.scope_id,NEW.model)
        AND NOT relay_hosted.text_terms_fit(relay_hosted.text_offer_terms(o),relay_hosted.text_purchase_terms(p))
        AND (prev.item IS NULL OR relay_hosted.text_terms_fit(relay_hosted.text_offer_terms(o),relay_hosted.text_purchase_terms(prev)))
    ON CONFLICT(item) DO UPDATE SET id=excluded.id,published_at=excluded.published_at,read_at=NULL;
    RETURN NULL;
END $$;
CREATE TRIGGER alert_supplier_cost AFTER UPDATE OF purchase_revision ON relay_hosted.text_model_rules
    FOR EACH ROW WHEN (NEW.admitted AND NEW.purchase_revision IS DISTINCT FROM OLD.purchase_revision)
    EXECUTE FUNCTION relay_hosted.alert_supplier_cost();

CREATE FUNCTION relay_hosted.owner_inbox_notices(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE referrals jsonb;
BEGIN
    referrals:=relay_hosted.owner_referral_notices(origin,tag);
    IF referrals IS NULL THEN RETURN NULL; END IF;
    RETURN (WITH prices AS (
        SELECT jsonb_build_object('id',a.id,'read',a.read_at IS NOT NULL,
            'published_at_ms',floor(extract(epoch FROM a.published_at)*1000)::bigint,
            'supplier_cost',jsonb_build_object('model',i.model,'source',i.source_label)) AS entry
        FROM relay_hosted.supplier_cost_alerts a JOIN relay_hosted.installations h ON h.id=a.installation_id
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE h.public_origin=origin AND a.published_at>statement_timestamp()-interval '30 days'
        ORDER BY a.published_at DESC,a.id DESC LIMIT 96
    ), combined AS (
        SELECT entry FROM prices UNION ALL SELECT value FROM jsonb_array_elements(referrals->'items')
    ), inbox AS (
        SELECT entry FROM combined ORDER BY (entry->>'published_at_ms')::bigint DESC,entry->>'id' DESC LIMIT 96
    )
    SELECT jsonb_build_object('items',coalesce(jsonb_agg(entry ORDER BY (entry->>'published_at_ms')::bigint DESC,
        entry->>'id' DESC),'[]')) FROM inbox);
END $$;

CREATE FUNCTION relay_hosted.read_owner_inbox_notices(origin text, tag bytea, ids uuid[]) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE prices uuid[]; referrals uuid[]; outcome text;
BEGIN
    IF (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    IF cardinality(ids) NOT BETWEEN 1 AND 96 OR cardinality(ids)<>(SELECT count(DISTINCT id) FROM unnest(ids) id)
        THEN RETURN 'invalid'; END IF;
    SELECT ARRAY(SELECT a.id FROM relay_hosted.supplier_cost_alerts a JOIN relay_hosted.installations h ON h.id=a.installation_id
        WHERE h.public_origin=origin AND a.id=ANY(ids) AND a.published_at>statement_timestamp()-interval '30 days'
        ORDER BY a.id FOR UPDATE OF a) INTO prices;
    SELECT ARRAY(SELECT id FROM unnest(ids) id WHERE id<>ALL(prices)) INTO referrals;
    IF cardinality(referrals)>0 THEN
        outcome:=relay_hosted.read_owner_referral_notices(origin,tag,referrals);
        IF outcome<>'applied' THEN RETURN outcome; END IF;
    END IF;
    UPDATE relay_hosted.supplier_cost_alerts SET read_at=clock_timestamp() WHERE id=ANY(prices) AND read_at IS NULL;
    RETURN 'applied';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.alert_supplier_cost(),relay_hosted.owner_inbox_notices(text,bytea),
    relay_hosted.read_owner_inbox_notices(text,bytea,uuid[]) FROM PUBLIC;
