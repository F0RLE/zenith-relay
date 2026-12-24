-- A set is admission evidence, not an authorization. A customer, operation,
-- offer, policy, transport or continuation is never shared by two holds.
CREATE TABLE relay_hosted.text_supply_sets (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions(id),
    fingerprint bytea NOT NULL CHECK (octet_length(fingerprint)=32),
    collision integer NOT NULL CHECK (collision>=0),
    items uuid[] NOT NULL,
    rates bigint[] NOT NULL,
    rules bigint[] NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(scope_id,fingerprint,collision),
    CHECK (cardinality(items) BETWEEN 1 AND 10000 AND cardinality(items)=cardinality(rates)
        AND cardinality(items)=cardinality(rules) AND array_position(items,NULL) IS NULL
        AND array_position(rates,NULL) IS NULL AND array_position(rules,NULL) IS NULL)
);
CREATE INDEX text_supply_sets_age ON relay_hosted.text_supply_sets(created_at,id);
CREATE TRIGGER immutable_supply_set BEFORE UPDATE ON relay_hosted.text_supply_sets
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- No rewrite of sealed receipts. They keep the original array (or the
-- pre-array single-offer convention). New holds cannot carry both formats.
ALTER TABLE relay_hosted.text_requests ADD COLUMN supply_set_id bigint
    REFERENCES relay_hosted.text_supply_sets(id),
    ADD CONSTRAINT one_text_supply_snapshot CHECK (supply_set_id IS NULL OR supply_items IS NULL);
CREATE INDEX text_request_supply_set ON relay_hosted.text_requests(supply_set_id) WHERE supply_set_id IS NOT NULL;
CREATE TRIGGER immutable_text_supply_set BEFORE UPDATE OF supply_set_id ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE FUNCTION relay_hosted.text_supply_fingerprint(items uuid[], rates bigint[], rules bigint[])
    RETURNS bytea LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT sha256(array_send($1)||array_send($2)||array_send($3))
$$;

-- Canonicalize once on publication or a cache miss. Reject an incomplete
-- join instead of silently losing a foreign, duplicate or withdrawn item.
CREATE FUNCTION relay_hosted.intern_text_supply(scope uuid, candidates uuid[]) RETURNS bigint
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE members uuid[]; prices bigint[]; revisions bigint[]; digest bytea; found_id bigint; slot integer;
BEGIN
    IF cardinality(candidates) NOT BETWEEN 1 AND 10000 OR array_ndims(candidates)<>1 THEN
        RAISE EXCEPTION 'invalid supply set' USING ERRCODE='22023';
    END IF;
    SELECT array_agg(m.id ORDER BY m.id),array_agg(m.purchase_revision ORDER BY m.id),
        array_agg(m.revision ORDER BY m.id) INTO members,prices,revisions
    FROM relay_hosted.text_model_rules m
    WHERE m.id=ANY(candidates) AND m.scope_id=scope AND m.admitted AND m.purchase_revision IS NOT NULL;
    IF cardinality(members) IS DISTINCT FROM cardinality(candidates) THEN
        RAISE EXCEPTION 'incomplete supply set' USING ERRCODE='22023';
    END IF;
    digest:=relay_hosted.text_supply_fingerprint(members,prices,revisions);
    LOOP
        -- Find the match and allocate its alternative in the SAME snapshot.
        -- A racing winner forces a retry, not a second copy in the next slot.
        SELECT min(s.id) FILTER (WHERE (s.items,s.rates,s.rules)=(members,prices,revisions)),
            coalesce(max(s.collision)+1,0) INTO found_id,slot
        FROM (SELECT * FROM relay_hosted.text_supply_sets b
              WHERE b.scope_id=scope AND b.fingerprint=digest FOR KEY SHARE) s;
        IF found_id IS NOT NULL THEN RETURN found_id; END IF;
        INSERT INTO relay_hosted.text_supply_sets(scope_id,fingerprint,collision,items,rates,rules)
            VALUES(scope,digest,slot,members,prices,revisions)
            ON CONFLICT(scope_id,fingerprint,collision) DO NOTHING RETURNING id INTO found_id;
        IF FOUND THEN RETURN found_id; END IF;
    END LOOP;
END $$;

CREATE FUNCTION relay_hosted.text_supply_members(r relay_hosted.text_requests, o relay_hosted.text_offers)
    RETURNS TABLE(item uuid,rate_revision bigint,rule_revision bigint)
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT m.item,m.rate,m.rule FROM relay_hosted.text_supply_sets s
    CROSS JOIN LATERAL unnest(s.items,s.rates,s.rules) m(item,rate,rule)
    WHERE (s.id,s.scope_id)=((r).supply_set_id,(o).scope_id) AND (r).offer_id=(o).id
    UNION ALL
    SELECT i,NULL::bigint,NULL::bigint FROM unnest(coalesce((r).supply_items,ARRAY[(o).inventory_id])) i
    WHERE (r).supply_set_id IS NULL AND (r).offer_id=(o).id
$$;

-- Used by diagnostics and compatibility tests, never to grant a send.
CREATE FUNCTION relay_hosted.text_supply_items(r relay_hosted.text_requests) RETURNS uuid[]
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT CASE WHEN (r).supply_set_id IS NULL THEN (r).supply_items ELSE
        (SELECT s.items FROM relay_hosted.text_supply_sets s JOIN relay_hosted.text_offers o ON o.scope_id=s.scope_id
         WHERE s.id=(r).supply_set_id AND o.id=(r).offer_id) END
$$;

REVOKE ALL ON relay_hosted.text_supply_sets FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.text_supply_fingerprint(uuid[],bigint[],bigint[]),
    relay_hosted.intern_text_supply(uuid,uuid[]),
    relay_hosted.text_supply_members(relay_hosted.text_requests,relay_hosted.text_offers),
    relay_hosted.text_supply_items(relay_hosted.text_requests) FROM PUBLIC;
