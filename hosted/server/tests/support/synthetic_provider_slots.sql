-- Database-only routes for capacity and upgrade fixtures. They never open a
-- vault or send a request. Keep both recovery foreign keys in force.
WITH payload AS MATERIALIZED (
    SELECT id,decode('5a485631','hex')||sha256(uuid_send(gen_random_uuid())) AS frame
    FROM relay_hosted.installations h
    WHERE NOT EXISTS(SELECT FROM relay_hosted.vault_bindings v WHERE v.installation_id=h.id)
), marker AS (
    INSERT INTO relay_hosted.vault_recovery_frames(installation_id,manifest_digest,ciphertext)
    SELECT id,sha256(frame),frame FROM payload RETURNING installation_id,manifest_digest
), binding AS (
    INSERT INTO relay_hosted.vault_bindings(installation_id,key_version,marker_digest)
    SELECT installation_id,1,manifest_digest FROM marker
), sources AS MATERIALIZED (
    SELECT h.id,source,decode('5a485631','hex')||sha256(uuid_send(source)) AS frame
    FROM relay_hosted.installations h CROSS JOIN unnest($1::uuid[]) source
), frames AS (
    INSERT INTO relay_hosted.vault_recovery_frames(installation_id,manifest_digest,ciphertext)
    SELECT id,sha256(frame),frame FROM sources RETURNING installation_id,manifest_digest
)
INSERT INTO relay_hosted.connection_secret_slots(installation_id,connection_id,purpose,revision,generation,manifest_digest)
    SELECT s.id,s.source,'provider',1,gen_random_uuid(),f.manifest_digest
    FROM sources s JOIN frames f ON (f.installation_id,f.manifest_digest)=(s.id,sha256(s.frame))
