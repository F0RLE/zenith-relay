-- One disposable, vault-encrypted access token per service account slot.
-- A crash can discard the cache, never the authoritative signed grant.
CREATE UNLOGGED TABLE relay_hosted.vertex_renewals (
    installation_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    purpose text NOT NULL DEFAULT 'provider' CHECK (purpose = 'provider'),
    revision bigint NOT NULL CHECK (revision > 0),
    lease uuid,
    retry_after timestamptz NOT NULL,
    ciphertext bytea CHECK (octet_length(ciphertext) BETWEEN 32 AND 4352),
    expires_ms bigint CHECK (expires_ms > 0),
    PRIMARY KEY (installation_id, connection_id),
    FOREIGN KEY (installation_id, connection_id, purpose)
        REFERENCES relay_hosted.connection_secret_slots ON DELETE CASCADE,
    CHECK ((ciphertext IS NULL) = (expires_ms IS NULL))
);
REVOKE ALL ON relay_hosted.vertex_renewals FROM PUBLIC;

CREATE FUNCTION relay_hosted.forget_vertex_renewal() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
AS $$
BEGIN
    DELETE FROM relay_hosted.vertex_renewals
    WHERE (installation_id, connection_id) = (OLD.installation_id, OLD.connection_id);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION relay_hosted.forget_vertex_renewal() FROM PUBLIC;
CREATE TRIGGER forget_vertex_renewal AFTER UPDATE OF revision, generation
    ON relay_hosted.connection_secret_slots
    FOR EACH ROW WHEN (OLD.purpose = 'provider')
    EXECUTE FUNCTION relay_hosted.forget_vertex_renewal();
