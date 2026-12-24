-- One routable source per verified grant owner and resource. This is an
-- installation-keyed tag, never a provider ID, token hash or login name.
CREATE TABLE relay_hosted.source_grant_capacity (
    installation_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    purpose text NOT NULL DEFAULT 'provider' CHECK (purpose = 'provider'),
    capacity_tag bytea NOT NULL CHECK (octet_length(capacity_tag) = 32),
    PRIMARY KEY (installation_id, connection_id),
    UNIQUE (installation_id, capacity_tag),
    FOREIGN KEY (installation_id, connection_id, purpose)
        REFERENCES relay_hosted.connection_secret_slots ON DELETE CASCADE
);
REVOKE ALL ON relay_hosted.source_grant_capacity FROM PUBLIC;

-- A revoked slot cannot be used again. Reauthentication replaces a live
-- generation in place and must retain the same resource binding.
CREATE FUNCTION relay_hosted.release_source_grant_capacity() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
AS $$
BEGIN
    DELETE FROM relay_hosted.source_grant_capacity
    WHERE (installation_id, connection_id) = (OLD.installation_id, OLD.connection_id);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION relay_hosted.release_source_grant_capacity() FROM PUBLIC;
CREATE TRIGGER release_source_grant_capacity AFTER UPDATE OF generation
    ON relay_hosted.connection_secret_slots
    FOR EACH ROW WHEN (OLD.purpose = 'provider' AND NEW.generation IS NULL)
    EXECUTE FUNCTION relay_hosted.release_source_grant_capacity();
