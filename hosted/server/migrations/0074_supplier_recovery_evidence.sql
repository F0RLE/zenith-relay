-- A closed request can still receive supplemental billing evidence. Only
-- the current physical permit can establish recovery for this binding.
CREATE OR REPLACE FUNCTION relay_hosted.clear_supplier_incident() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM relay_hosted.text_supplier_incidents) THEN
        RETURN NEW;
    END IF;
    DELETE FROM relay_hosted.text_supplier_incidents f
    USING relay_hosted.text_requests r, relay_hosted.text_purchase_attempts a
    WHERE r.id=NEW.request_id AND a.attempt_id=r.attempt_id AND f.item=a.item
        AND r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
        AND NEW.observed_at<r.close_by AND f.attempt<>r.attempt_id;
    RETURN NEW;
END $$;
