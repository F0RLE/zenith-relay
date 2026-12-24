-- Verified device grants also reserve their issuer against unidentified
-- grants. Existing grants and static keys already use that tag as capacity_tag.
ALTER TABLE relay_hosted.source_grant_capacity
    ADD COLUMN issuer_tag bytea CHECK (
        issuer_tag IS NULL OR (
            included AND plan_connector IS NULL
            AND octet_length(issuer_tag) = 32 AND issuer_tag <> capacity_tag
        )
    );
CREATE INDEX source_grant_capacity_issuer
    ON relay_hosted.source_grant_capacity (installation_id, issuer_tag)
    WHERE issuer_tag IS NOT NULL;
