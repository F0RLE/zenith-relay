-- Catalog and reservation witnesses can request one source outside the
-- quote/claim functions. Keep the same item lookup regardless of the
-- caller's plan mode; restore that mode on return.
ALTER FUNCTION relay_hosted.text_compatible_supply(
    uuid,text,integer,integer,integer,integer,integer,boolean,text,uuid)
    SET plan_cache_mode TO force_generic_plan;
