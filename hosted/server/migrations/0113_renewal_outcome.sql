-- An expired claim without a recorded rejection is ambiguous (including
-- pre-upgrade claims). Neither outcome permits reusing a rotating token.
ALTER TABLE relay_hosted.partner_renewals
    ADD COLUMN rejected boolean NOT NULL DEFAULT false
        CHECK (NOT rejected OR (lease IS NOT NULL AND wait_until IS NULL));
