-- Read saved facts only. In particular the catalog observation does not make
-- a dispatch claim or attest health, and sandbox checkout is not merchant proof.
CREATE FUNCTION relay_hosted.owner_readiness_facts(origin text,tag bytea,provider uuid,binding bytea)
RETURNS TABLE(mode text,revision bigint,observed_at_ms bigint,scope_checked_at_ms bigint,
    scope_valid_until_ms bigint,scope_binding_matches boolean,offer_published boolean,sandbox_checkout boolean)
LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT s.mode,s.revision,floor(extract(epoch FROM statement_timestamp())*1000)::bigint,
        floor(extract(epoch FROM q.created_at)*1000)::bigint,
        floor(extract(epoch FROM q.expires_at)*1000)::bigint,
        coalesce(p.id=provider AND p.binding=binding,false),
        EXISTS(SELECT FROM relay_hosted.active_text_listings l WHERE l.public_origin=i.public_origin AND l.scope_id=q.id),
        relay_hosted.local_checkout(origin) AND EXISTS(SELECT FROM relay_hosted.checkout_methods WHERE disabled_at IS NULL)
    FROM relay_hosted.owner_passkey_session(origin,tag) a
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=a.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    LEFT JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        AND q.mode='qualification' AND q.revision=s.revision AND q.confirmed_by_passkey_id IS NOT NULL
    LEFT JOIN relay_hosted.identity_providers p ON p.id=q.provider_id
    WHERE a.verifier IS NOT NULL AND s.restore_operation IS NULL
$$;

REVOKE ALL ON FUNCTION relay_hosted.owner_readiness_facts(text,bytea,uuid,bytea) FROM PUBLIC;
