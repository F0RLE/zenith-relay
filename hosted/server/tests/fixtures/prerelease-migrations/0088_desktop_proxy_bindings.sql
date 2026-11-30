CREATE TABLE relay_hosted.desktop_copy_proxies (
    installation_id uuid NOT NULL REFERENCES relay_hosted.vault_bindings,
    device_id uuid NOT NULL REFERENCES relay_hosted.management_devices,
    binding_id uuid NOT NULL CHECK (binding_id<>'00000000-0000-0000-0000-000000000000'),
    proxy_id uuid NOT NULL,
    route_tag bytea NOT NULL CHECK (octet_length(route_tag)=32),
    PRIMARY KEY (installation_id,device_id,binding_id),
    UNIQUE (installation_id,proxy_id)
);

-- Shared slots keep independent revisions and tombstones. Only their protected
-- generation is shared; dropping the last live slot makes that file collectible.
ALTER TABLE relay_hosted.connection_secret_slots
    ADD COLUMN shared_proxy_id uuid,
    ADD FOREIGN KEY (installation_id,shared_proxy_id)
        REFERENCES relay_hosted.desktop_copy_proxies(installation_id,proxy_id),
    ADD CHECK (shared_proxy_id IS NULL OR (purpose='proxy' AND (generation IS NULL OR revision=1))),
    DROP CONSTRAINT connection_secret_slots_generation_key;

CREATE UNIQUE INDEX private_vault_generation ON relay_hosted.connection_secret_slots(generation)
    WHERE shared_proxy_id IS NULL AND generation IS NOT NULL;
CREATE INDEX live_shared_proxy ON relay_hosted.connection_secret_slots(installation_id,shared_proxy_id)
    WHERE shared_proxy_id IS NOT NULL AND generation IS NOT NULL;
