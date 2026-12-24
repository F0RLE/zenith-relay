CREATE OR REPLACE FUNCTION relay_hosted.record_profile_device(p_tag bytea,p_owner boolean,p_device jsonb)
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE desktop boolean := p_device->>'client' = 'desktop';
BEGIN
    IF octet_length(p_tag)<>32 OR jsonb_typeof(p_device)<>'object' OR octet_length(p_device::text)>512 THEN RETURN; END IF;
    IF p_owner THEN
        UPDATE relay_hosted.admin_sessions
        SET device=coalesce(device || '{"client":"desktop"}'::jsonb,p_device)
        WHERE verifier=p_tag AND (device IS NULL OR (desktop AND device->>'client' IS DISTINCT FROM 'desktop'));
    ELSE
        UPDATE relay_hosted.customer_sessions
        SET device=coalesce(device || '{"client":"desktop"}'::jsonb,p_device)
        WHERE verifier=p_tag AND (device IS NULL OR (desktop AND device->>'client' IS DISTINCT FROM 'desktop'));
    END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_profile_device(bytea,boolean,jsonb) FROM PUBLIC;
