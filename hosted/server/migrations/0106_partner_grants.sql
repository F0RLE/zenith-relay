-- A source is included only after a successful vault-backed OAuth exchange.
-- Sharing an API host with a subscription never changes an existing API key.
ALTER TABLE relay_hosted.source_grant_capacity
    ADD COLUMN included boolean NOT NULL DEFAULT false;

-- Unlike Vertex assertions a refresh token may rotate on use. The claim is
-- durable and has no steal timeout: uncertain delivery requires a new sign-in.
CREATE TABLE relay_hosted.partner_renewals (
    installation_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    purpose text NOT NULL DEFAULT 'provider' CHECK (purpose='provider'),
    revision bigint NOT NULL CHECK (revision>0),
    lease uuid,
    ciphertext bytea CHECK (octet_length(ciphertext) BETWEEN 32 AND 66048),
    expires_ms bigint CHECK (expires_ms>0),
    PRIMARY KEY (installation_id,connection_id),
    FOREIGN KEY (installation_id,connection_id,purpose)
        REFERENCES relay_hosted.connection_secret_slots ON DELETE CASCADE,
    CHECK ((ciphertext IS NULL)=(expires_ms IS NULL)),
    CHECK (lease IS NOT NULL OR ciphertext IS NOT NULL)
);
REVOKE ALL ON relay_hosted.partner_renewals FROM PUBLIC;

CREATE FUNCTION relay_hosted.forget_partner_renewal() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    DELETE FROM relay_hosted.partner_renewals
    WHERE (installation_id,connection_id)=(OLD.installation_id,OLD.connection_id);
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.forget_partner_renewal() FROM PUBLIC;
CREATE TRIGGER forget_partner_renewal AFTER UPDATE OF revision,generation
    ON relay_hosted.connection_secret_slots FOR EACH ROW WHEN (OLD.purpose='provider')
    EXECUTE FUNCTION relay_hosted.forget_partner_renewal();

-- Verification only consumes the owner's permit. No source, slot, public
-- address or reusable approval is created.
ALTER TABLE relay_hosted.web_source_intakes
    ADD COLUMN partner_verified boolean NOT NULL DEFAULT false
    CHECK (NOT partner_verified OR (cancelled_at IS NOT NULL
        AND endpoint LIKE 'urn:relay:verify:%' AND edit_target IS NULL));

CREATE FUNCTION relay_hosted.finish_partner_verification(origin text,iid uuid,op uuid,verifier bytea)
    RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE stamp timestamptz;
BEGIN
    PERFORM FROM relay_hosted.web_source_access(origin,iid,op,verifier);
    IF NOT FOUND THEN RETURN false; END IF;
    stamp:=clock_timestamp();
    UPDATE relay_hosted.web_source_intakes w
    SET partner_verified=true,cancelled_at=stamp,session_tag=NULL,verifier_digest=NULL,payload_mac=NULL
    WHERE (w.installation_id,w.operation_id,w.verifier_digest)=(iid,op,verifier)
        AND w.endpoint LIKE 'urn:relay:verify:%' AND w.edit_target IS NULL
        AND NOT w.proxied AND w.expires_at>stamp AND w.committed_at IS NULL;
    RETURN FOUND;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.finish_partner_verification(text,uuid,uuid,bytea) FROM PUBLIC;

-- The same admission check is used when pinning a hold and claiming it.
-- Do not create local_account_supply rows: those require the account bridge.
CREATE FUNCTION relay_hosted.partner_item(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.text_inventory i
        JOIN relay_hosted.service_control c ON c.qualification_scope_ref=i.scope_id
        JOIN relay_hosted.source_grant_capacity g
            ON (g.installation_id,g.connection_id)=(c.installation_id,i.source_id)
        WHERE i.id=$1 AND g.included)
$$;
REVOKE ALL ON FUNCTION relay_hosted.partner_item(uuid) FROM PUBLIC;

-- Narrow existing functions in place, preserving the owner/session locks,
-- model and transport compatibility, backup consent and financial fences.
DO $migration$
DECLARE
    target regprocedure;
    before_text text;
    after_text text;
    original text;
BEGIN
    FOR target,before_text,after_text IN
        SELECT * FROM (VALUES
          ('relay_hosted.web_source_receipt(text,bytea,uuid)'::regprocedure,
           'WHEN receipt.cancelled_at IS NOT NULL THEN',
           $m$WHEN receipt.partner_verified THEN jsonb_build_object('state','verified','operation_id',op)
           WHEN receipt.cancelled_at IS NOT NULL THEN$m$),
          ('relay_hosted.text_endpoint_wire(text)'::regprocedure,
           'WHEN endpoint ~ ''^https://',
           $m$WHEN endpoint IN ('https://api.kimi.com/coding/v1/chat/completions',
               'https://api.kimi.ai/coding/v1/chat/completions',
               'https://api.individual.githubcopilot.com/chat/completions') THEN 'chat_completions'
           WHEN endpoint ~ '^https://$m$),
          ('relay_hosted.approve_web_source(text,bytea,uuid,text,text,text[],boolean,bytea,bytea)'::regprocedure,
           'OR wire IS NULL',
           $m$OR (wire IS NULL AND NOT (NOT proxied AND cardinality(declared)=0 AND url IN (
               'urn:relay:verify:anthropic.claude_pkce','urn:relay:verify:google.antigravity_pkce',
               'urn:relay:verify:google.ultra_pkce','urn:relay:verify:github.copilot_device',
               'urn:relay:verify:moonshot.kimi_com_device','urn:relay:verify:moonshot.kimi_ai_device',
               'urn:relay:verify:xai.grok_build_device','urn:relay:verify:meta.muse_code_device',
               'urn:relay:verify:cognition.devin_pkce'))) OR url IS NULL$m$),
          ('relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea)'::regprocedure,
           $m$right(w.endpoint,18)='/publishers/google'$m$,
           $m$right(w.endpoint,18)='/publishers/google' OR w.endpoint LIKE 'urn:relay:verify:%'
               OR w.endpoint IN ('https://api.kimi.com/coding/v1/chat/completions',
                   'https://api.kimi.ai/coding/v1/chat/completions',
                   'https://api.individual.githubcopilot.com/chat/completions')$m$),
          ('relay_hosted.web_grant_target(text,uuid,uuid,bytea)'::regprocedure,
           $m$AND (w.endpoint IN ('https://router.huggingface.co/v1/chat/completions',$m$,
           $m$AND ((w.endpoint LIKE 'urn:relay:verify:%' AND w.edit_target IS NULL)
               OR w.endpoint IN ('https://api.anthropic.com/v1/messages',
               'https://generativelanguage.googleapis.com/v1beta/interactions',
               'https://api.kimi.com/coding/v1/chat/completions','https://api.kimi.ai/coding/v1/chat/completions',
               'https://api.x.ai/v1','https://api.meta.ai/v1/chat/completions',
               'https://api.individual.githubcopilot.com/chat/completions',
               'https://router.huggingface.co/v1/chat/completions',$m$),
          ('relay_hosted.admitted_account_only(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)'::regprocedure,
           'FROM relay_hosted.local_account_supply a',
           $m$FROM (SELECT installation_id,source_id,item,configured FROM relay_hosted.local_account_supply
               UNION ALL SELECT g.installation_id,g.connection_id,x.id,true
               FROM relay_hosted.source_grant_capacity g
               JOIN relay_hosted.service_control c ON c.installation_id=g.installation_id
               JOIN relay_hosted.text_inventory x ON (x.scope_id,x.source_id)=(c.qualification_scope_ref,g.connection_id)
               WHERE g.included AND x.scope_id=(o).scope_id AND x.model=(o).model) a$m$),
          ('relay_hosted.authorized_text_request_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)'::regprocedure,
           'AND (NOT p.account_only OR EXISTS(',
           $m$AND (NOT relay_hosted.partner_item(s.id) OR (
               (r).websocket_features IS NULL AND (r).cache_policy=0 AND NOT s.uses_proxy
               AND EXISTS(SELECT FROM relay_hosted.text_purchase_rates price
                   WHERE (price.item,price.revision)=(s.id,s.rate_revision)
                   AND relay_hosted.text_terms_fit('{"input":0,"cached":0,"output":0,"short":0,"long":0}',
                       relay_hosted.text_purchase_terms(price)))))
           AND (NOT p.account_only OR relay_hosted.partner_item(s.id) OR EXISTS($m$)
        ) changes(procedure_id,pattern,replacement)
    LOOP
        original:=pg_get_functiondef(target);
        IF array_length(string_to_array(original,before_text),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unexpected partner contract: %',target;
        END IF;
        EXECUTE replace(original,before_text,after_text);
    END LOOP;
END $migration$;
