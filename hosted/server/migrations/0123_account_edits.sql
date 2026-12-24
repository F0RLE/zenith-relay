-- The private workspace retains the proposed edit. The server only needs an
-- opaque receipt, scoped to the installation, its owner and the bound store.
CREATE TABLE relay_hosted.account_edits (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    owner_id uuid NOT NULL REFERENCES relay_hosted.users(id),
    inventory_id uuid NOT NULL,
    operation_id uuid NOT NULL CHECK (operation_id <> '00000000-0000-0000-0000-000000000000'),
    fingerprint bytea NOT NULL CHECK (octet_length(fingerprint)=32),
    ticket uuid UNIQUE NOT NULL DEFAULT gen_random_uuid(),
    outcome text NOT NULL DEFAULT 'pending' CHECK (outcome IN ('pending','applied','rejected')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    decided_at timestamptz,
    CHECK ((outcome='pending')=(decided_at IS NULL)),
    PRIMARY KEY (installation_id,owner_id,inventory_id,operation_id)
);
REVOKE ALL ON relay_hosted.account_edits FROM PUBLIC;
CREATE UNIQUE INDEX one_prepared_account_edit ON relay_hosted.account_edits(installation_id,inventory_id)
    WHERE outcome='pending';

CREATE FUNCTION relay_hosted.account_edit_owner(origin text, tag bytea, inventory uuid)
    RETURNS TABLE (installation_id uuid, owner_id uuid)
    LANGUAGE sql STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT i.id,i.owner_user_id FROM relay_hosted.installations i
    WHERE i.public_origin=$1 AND i.owner_user_id=(relay_hosted.lock_owner_payment_session($1,$2)).user_id
        AND (i.account_supply_store=$3 OR $1 ~ '^https://localhost(:[0-9]+)?$')
$$;

CREATE FUNCTION relay_hosted.reserve_account_edit(origin text, tag bytea, inventory uuid,
    operation uuid, fingerprint bytea) RETURNS TABLE (outcome text, ticket uuid)
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE actor record;
BEGIN
    SELECT * INTO actor FROM relay_hosted.account_edit_owner(origin,tag,inventory);
    IF NOT FOUND THEN RETURN; END IF;
    RETURN QUERY INSERT INTO relay_hosted.account_edits AS a
        (installation_id,owner_id,inventory_id,operation_id,fingerprint)
        VALUES (actor.installation_id,actor.owner_id,inventory,operation,$5)
        ON CONFLICT DO NOTHING RETURNING 'new'::text,a.ticket;
    IF FOUND THEN RETURN; END IF;
    RETURN QUERY SELECT CASE WHEN a.fingerprint=$5 THEN a.outcome ELSE 'conflict' END,a.ticket
        FROM relay_hosted.account_edits a
        WHERE (a.installation_id,a.owner_id,a.inventory_id,a.operation_id)
            =(actor.installation_id,actor.owner_id,inventory,operation);
END $$;

CREATE FUNCTION relay_hosted.read_account_edit(origin text, tag bytea, inventory uuid, operation uuid)
    RETURNS TABLE (outcome text, ticket uuid)
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    SELECT a.outcome,a.ticket FROM relay_hosted.account_edit_owner($1,$2,$3) actor
        JOIN relay_hosted.account_edits a USING(installation_id,owner_id)
        WHERE a.inventory_id=$3 AND a.operation_id=$4
$$;

-- Run in the same transaction as roster and route activation. Revocation
-- before the lock or a recovery that already rejected the edit wins.
CREATE FUNCTION relay_hosted.commit_account_edit(origin text, tag bytea, inventory uuid, receipt uuid)
    RETURNS boolean LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    WITH committed AS (
        UPDATE relay_hosted.account_edits a SET outcome='applied',decided_at=clock_timestamp()
        FROM relay_hosted.account_edit_owner($1,$2,$3) actor
        WHERE (a.installation_id,a.owner_id,a.inventory_id,a.ticket)
            =(actor.installation_id,actor.owner_id,$3,$4) AND a.outcome='pending'
        RETURNING true
    ) SELECT EXISTS(SELECT FROM committed)
$$;

-- The exclusive workspace holder calls this before building the runtime.
-- UPDATE waits out a racing COMMIT, then reads the final decision. A nil
-- ticket closes an abandoned reservation with no prepared file, never a grant.
CREATE FUNCTION relay_hosted.recover_account_edit(origin text, inventory uuid, receipt uuid)
    RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; actor uuid; result text;
    empty CONSTANT uuid := '00000000-0000-0000-0000-000000000000';
BEGIN
    SELECT i.id,i.owner_user_id INTO iid,actor FROM relay_hosted.installations i
        WHERE i.public_origin=origin AND (i.account_supply_store=inventory
            OR origin ~ '^https://localhost(:[0-9]+)?$') FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    UPDATE relay_hosted.account_edits a SET outcome='rejected',decided_at=clock_timestamp()
        WHERE a.installation_id=iid AND a.inventory_id=inventory AND a.outcome='pending'
            AND (receipt=empty OR a.ticket=receipt);
    IF receipt=empty THEN RETURN 'empty'; END IF;
    SELECT a.outcome INTO result FROM relay_hosted.account_edits a
        WHERE (a.installation_id,a.owner_id,a.inventory_id,a.ticket)=(iid,actor,inventory,receipt);
    RETURN result;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.account_edit_owner(text,bytea,uuid),
    relay_hosted.reserve_account_edit(text,bytea,uuid,uuid,bytea),
    relay_hosted.read_account_edit(text,bytea,uuid,uuid),
    relay_hosted.commit_account_edit(text,bytea,uuid,uuid),
    relay_hosted.recover_account_edit(text,uuid,uuid) FROM PUBLIC;
