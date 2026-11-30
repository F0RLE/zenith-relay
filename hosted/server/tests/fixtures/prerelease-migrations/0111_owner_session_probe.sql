CREATE FUNCTION relay_hosted.owner_session_active(origin text,tag bytea)
RETURNS boolean LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT relay_hosted.owner_usage_session(origin,tag)
$$;

REVOKE ALL ON FUNCTION relay_hosted.owner_session_active(text,bytea) FROM PUBLIC;
