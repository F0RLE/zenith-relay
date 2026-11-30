-- The newest check contributes at most one row to each catalog or routing lookup.
ALTER FUNCTION relay_hosted.fresh_gemini_cache_check(uuid, bigint, uuid, timestamptz) ROWS 1;
