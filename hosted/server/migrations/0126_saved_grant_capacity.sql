-- Existing reservations keep their exact tags. An issuer-wide tag is a
-- scheduling boundary, not evidence that two new logins have the same owner.
ALTER TABLE relay_hosted.source_grant_capacity
    ADD COLUMN shared boolean NOT NULL DEFAULT false
        CHECK (NOT shared OR (included AND issuer_tag IS NULL)),
    DROP CONSTRAINT source_grant_capacity_installation_id_capacity_tag_key;
CREATE UNIQUE INDEX source_grant_verified_owner
    ON relay_hosted.source_grant_capacity (installation_id,capacity_tag) WHERE NOT shared;
CREATE INDEX source_grant_shared_owner
    ON relay_hosted.source_grant_capacity (installation_id,capacity_tag) WHERE shared;

-- The caller has locked the publication(s) and the source's inventory.
-- Serialize admissions even for different models, then take a fresh snapshot.
-- Parked epochs release capacity only after their in-flight work drains.
CREATE FUNCTION relay_hosted.grant_capacity_available(iid uuid, scope uuid, target uuid)
    RETURNS boolean LANGUAGE plpgsql VOLATILE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE candidate relay_hosted.source_grant_capacity;
BEGIN
    SELECT * INTO candidate FROM relay_hosted.source_grant_capacity
        WHERE (installation_id,connection_id)=(iid,target);
    IF NOT FOUND THEN RETURN true; END IF;
    IF current_setting('transaction_isolation') <> 'read committed' THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('grant-admit:'||iid::text||':'||
        encode(coalesce(candidate.issuer_tag,candidate.capacity_tag),'hex'),0));
    RETURN NOT EXISTS (
        SELECT FROM relay_hosted.source_grant_capacity g
        LEFT JOIN relay_hosted.source_serving v
            ON (v.installation_id,v.source_id)=(g.installation_id,g.connection_id)
        WHERE g.installation_id=iid AND g.connection_id<>target
            AND (g.capacity_tag=candidate.capacity_tag OR g.capacity_tag=candidate.issuer_tag
                OR g.issuer_tag=candidate.capacity_tag)
            AND (relay_hosted.source_in_pool(scope,g.connection_id,coalesce(v.inventory_epoch,0))
                OR relay_hosted.text_source_in_flight(g.connection_id))
    );
END $$;
REVOKE ALL ON FUNCTION relay_hosted.grant_capacity_available(uuid,uuid,uuid) FROM PUBLIC;

-- Both ways of admitting a source must return the normal conflict result
-- before writing any rules, consuming a confirmation or recording a receipt.
DO $migration$
DECLARE target regprocedure; original text; pattern text; replacement text;
BEGIN
    FOR target,pattern,replacement IN SELECT * FROM (VALUES
        ('relay_hosted.change_base_text_rule_internal(text,bytea,uuid,uuid,bigint,text,jsonb,bytea,bigint,bigint,boolean,boolean,bigint,boolean)'::regprocedure,
         $m$IF r.admitted THEN RETURN 'conflict'; END IF;$m$,
         $m$IF r.admitted OR relay_hosted.grant_capacity_available(iid,i.scope_id,i.source_id) IS NOT TRUE
            THEN RETURN 'conflict'; END IF;$m$),
        ('relay_hosted.apply_desktop_pool_review(text,bytea,uuid,bytea,bigint,bigint,boolean,boolean,bigint)'::regprocedure,
         $m$IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;$m$,
         $m$IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
         IF r.plan->>'action'='include' AND relay_hosted.grant_capacity_available(d.installation_id,scope,r.source_id) IS NOT TRUE
            THEN RETURN 'conflict'; END IF;$m$)
    ) changes(procedure_id,before_text,after_text)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,pattern),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected grant admission contract: %',target;
        END IF;
        EXECUTE replace(original,pattern,replacement);
    END LOOP;
END $migration$;
