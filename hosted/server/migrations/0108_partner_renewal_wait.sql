-- A live lease can be observed, never stolen. For a released lease the
-- deadline suppresses retries after a proven pre-send failure. Existing
-- unresolved claims have no deadline and still require reauthorization.
ALTER TABLE relay_hosted.partner_renewals
    ADD COLUMN wait_until timestamptz;
