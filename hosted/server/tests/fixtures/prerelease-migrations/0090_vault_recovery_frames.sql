-- Only authenticated ZHV1 envelopes enter database backups; the key stays outside PostgreSQL.
CREATE TABLE relay_hosted.vault_recovery_frames (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations,
    manifest_digest bytea NOT NULL,
    ciphertext bytea NOT NULL,
    PRIMARY KEY (installation_id,manifest_digest),
    CHECK (octet_length(ciphertext) BETWEEN 33 AND 65568),
    CHECK (substr(ciphertext,1,4)=decode('5a485631','hex') AND manifest_digest=sha256(ciphertext))
);

-- Existing installations seed their authenticated file-backed frames in maintenance.
ALTER TABLE relay_hosted.vault_bindings ADD CONSTRAINT recoverable_vault_binding
    FOREIGN KEY (installation_id,marker_digest)
    REFERENCES relay_hosted.vault_recovery_frames (installation_id,manifest_digest) NOT VALID;
ALTER TABLE relay_hosted.connection_secret_slots ADD CONSTRAINT recoverable_vault_slot
    FOREIGN KEY (installation_id,manifest_digest)
    REFERENCES relay_hosted.vault_recovery_frames (installation_id,manifest_digest) NOT VALID;
CREATE INDEX vault_live_frame ON relay_hosted.connection_secret_slots(installation_id,manifest_digest)
    WHERE manifest_digest IS NOT NULL;

-- Keep only referenced frames online. Previous generations remain available at
-- earlier recovery points for the lifetime of the corresponding backup/WAL chain.
CREATE FUNCTION relay_hosted.retire_vault_frame() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF OLD.manifest_digest IS NULL THEN RETURN NULL; END IF;
    IF TG_OP='UPDATE' AND OLD.manifest_digest IS NOT DISTINCT FROM NEW.manifest_digest THEN
        RETURN NULL;
    END IF;
    DELETE FROM relay_hosted.vault_recovery_frames f
    WHERE (f.installation_id,f.manifest_digest)=(OLD.installation_id,OLD.manifest_digest)
        AND NOT EXISTS (SELECT FROM relay_hosted.connection_secret_slots s
            WHERE (s.installation_id,s.manifest_digest)=(f.installation_id,f.manifest_digest))
        AND NOT EXISTS (SELECT FROM relay_hosted.vault_bindings b
            WHERE (b.installation_id,b.marker_digest)=(f.installation_id,f.manifest_digest));
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.retire_vault_frame() FROM PUBLIC;
CREATE TRIGGER retire_vault_frame AFTER UPDATE OF manifest_digest OR DELETE
    ON relay_hosted.connection_secret_slots FOR EACH ROW EXECUTE FUNCTION relay_hosted.retire_vault_frame();
