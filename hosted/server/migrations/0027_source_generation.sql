ALTER TABLE relay_hosted.web_source_intakes
    ADD COLUMN group_overrides jsonb NOT NULL DEFAULT '{}'::jsonb
        CHECK (jsonb_typeof(group_overrides)='object');

CREATE FUNCTION relay_hosted.generation_address_matches(saved text, checked text) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT saved=checked OR (right(saved,3)='/v1'
        AND checked IN (saved||'/messages',left(saved,-3)||'/v1beta'))
$$;

-- Credentials keep their saved origin and proxy. Each additional path still
-- needs its own exact outbound approval and model qualification.
CREATE OR REPLACE FUNCTION relay_hosted.source_copy_route(iid uuid, source uuid, endpoint text, proxied boolean) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT NOT EXISTS(SELECT FROM relay_hosted.desktop_source_copies c
        WHERE (c.installation_id,c.source_id)=($1,$2) AND c.committed_at IS NOT NULL
        AND (c.plan->>'endpoint',c.plan->'proxy'<>'null'::jsonb) IS DISTINCT FROM ($3,$4))
    AND NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w
        WHERE (w.installation_id,w.source_id)=($1,$2) AND w.committed_at IS NOT NULL
        AND (w.proxied<>$4 OR NOT relay_hosted.generation_address_matches(w.endpoint,$3)))
$$;

CREATE FUNCTION relay_hosted.reset_source_generation_address() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF OLD.endpoint<>NEW.endpoint THEN NEW.group_overrides:='{}'; END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER reset_source_generation_address BEFORE UPDATE OF endpoint ON relay_hosted.web_source_intakes
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reset_source_generation_address();

CREATE FUNCTION relay_hosted.text_inventory_revoked(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_route_fences f WHERE f.item=$1)
        OR EXISTS(SELECT FROM relay_hosted.text_fences f JOIN relay_hosted.text_offers o ON o.id=f.offer_id
            WHERE o.inventory_id=$1)
$$;

CREATE FUNCTION relay_hosted.source_generation_view(iid uuid, target uuid) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH saved AS MATERIALIZED (
        SELECT w.configuration_revision,w.group_overrides,w.models,
            CASE WHEN w.endpoint IS NULL THEN NULL
                WHEN right(w.endpoint,12)='/v1/messages' THEN 'messages'
                WHEN right(w.endpoint,7)='/v1beta' THEN 'gemini' ELSE 'responses' END AS configured,
            s.qualification_scope_ref AS scope,coalesce(v.inventory_epoch,0) AS epoch
        FROM relay_hosted.connection_secret_slots k
        JOIN relay_hosted.service_control s ON s.installation_id=k.installation_id
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(iid,target)
        LEFT JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(iid,target)
            AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
        WHERE (k.installation_id,k.connection_id,k.purpose)=(iid,target,'provider')
            AND k.generation IS NOT NULL AND v.action IS DISTINCT FROM 'trash'
    ), checked AS (
        SELECT i.model,x.wire_api FROM saved s
        JOIN relay_hosted.current_text_inventory i ON (i.installation_id,i.source_id,i.scope_id)=(iid,target,s.scope)
        JOIN relay_hosted.text_inventory x ON x.id=i.id
        WHERE relay_hosted.source_copy_route(iid,target,i.base_url,i.uses_proxy)
            AND NOT relay_hosted.text_inventory_revoked(i.id)
    ), ids AS MATERIALIZED (
        SELECT m.model COLLATE "C" FROM saved s
        CROSS JOIN LATERAL relay_hosted.member_source_model_ids(iid,target,s.scope,s.epoch,statement_timestamp()) m(model)
    ), models AS (
        SELECT model FROM ids
        UNION
        SELECT m.model COLLATE "C" FROM saved s CROSS JOIN LATERAL unnest(s.models) m(model)
        WHERE NOT EXISTS (SELECT FROM ids)
    ), options AS (
        SELECT m.model,p.publisher,to_jsonb(ARRAY(
            SELECT c.wire_api FROM checked c WHERE c.model=m.model
            UNION
            -- An explicitly configured endpoint can be selected before qualification.
            -- This option does not admit the model or grant a dispatch route.
            SELECT s.configured FROM saved s WHERE s.configured IS NOT NULL AND
                (s.configured='responses' OR (m.model COLLATE "C" ~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$'))
            ORDER BY 1
        )) AS wires
        FROM models m LEFT JOIN relay_hosted.reference_publishers p
            ON (p.installation_id,p.model)=(iid,lower(m.model COLLATE "C"))
    )
    SELECT jsonb_build_object('source_id',target,'revision',s.configuration_revision::text,
        'group_overrides',coalesce(s.group_overrides,'{}'::jsonb),
        'items',coalesce((SELECT jsonb_agg(jsonb_build_object('model',o.model,'group',o.publisher,'wires',o.wires)
            ORDER BY array_position(l.publisher_order,coalesce(o.publisher,'')) NULLS LAST,
                array_position(l.model_order,o.model) NULLS LAST,o.publisher NULLS LAST,o.model)
            FROM options o LEFT JOIN relay_hosted.model_display_layout l ON l.installation_id=iid),'[]'::jsonb))
    FROM saved s
$$;

CREATE FUNCTION relay_hosted.owner_source_generation(origin text, tag bytea, target uuid) RETURNS jsonb
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    RETURN coalesce((SELECT relay_hosted.source_generation_view(h.id,target)
        FROM relay_hosted.installations h WHERE h.public_origin=origin),'{}'::jsonb);
END $$;

CREATE FUNCTION relay_hosted.save_source_generation(origin text, tag bytea, target uuid, expected bigint, choices jsonb)
    RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; iid uuid; current_view jsonb; stamp timestamptz;
BEGIN
    IF jsonb_typeof(choices)<>'object' OR octet_length(choices::text)>16384 OR expected<0
        THEN RETURN 'invalid'; END IF;
    IF EXISTS(SELECT FROM jsonb_each_text(choices) c
            WHERE c.key COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
                OR c.value IS NULL OR c.value NOT IN ('responses','messages','gemini'))
        THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id INTO STRICT iid FROM relay_hosted.installations h WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||target::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    current_view:=relay_hosted.source_generation_view(iid,target);
    IF current_view->>'revision' IS NULL THEN RETURN 'missing'; END IF;
    -- A retry after a lost response succeeds without rewriting the revision.
    IF current_view->'group_overrides'=choices THEN RETURN 'saved'; END IF;
    IF (current_view->>'revision')::bigint<>expected OR expected>=9223372036854775807 THEN RETURN 'conflict'; END IF;
    IF EXISTS(SELECT FROM jsonb_each_text(choices) c
        WHERE current_view->'group_overrides'->>c.key IS DISTINCT FROM c.value AND NOT EXISTS (
            SELECT FROM jsonb_array_elements(current_view->'items') m
            WHERE coalesce(m->>'group','other')=c.key AND m->'wires' ? c.value
        )) THEN RETURN 'conflict'; END IF;
    UPDATE relay_hosted.web_source_intakes w
        SET group_overrides=choices,configuration_revision=expected+1
        WHERE (w.installation_id,w.source_id)=(iid,target) AND w.committed_at IS NOT NULL
            AND w.edit_target IS NULL AND w.configuration_revision=expected;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    RETURN 'saved';
END $$;

-- This fence is rechecked under the source lock before dispatch. It filters
-- future sends without changing qualification records, offers or settlement.
CREATE OR REPLACE FUNCTION relay_hosted.text_inventory_fenced(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_inventory_revoked($1)
        OR EXISTS(SELECT FROM relay_hosted.text_inventory i
            JOIN relay_hosted.service_control s ON s.qualification_scope_ref=i.scope_id
            JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(s.installation_id,i.source_id)
                AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
            LEFT JOIN relay_hosted.reference_publishers p ON (p.installation_id,p.model)=(s.installation_id,lower(i.model COLLATE "C"))
            WHERE i.id=$1 AND (w.group_overrides->>coalesce(p.publisher,'other'))<>i.wire_api)
$$;

REVOKE ALL ON FUNCTION relay_hosted.generation_address_matches(text,text),
    relay_hosted.reset_source_generation_address(),
    relay_hosted.text_inventory_revoked(uuid),
    relay_hosted.source_generation_view(uuid,uuid),
    relay_hosted.owner_source_generation(text,bytea,uuid),
    relay_hosted.save_source_generation(text,bytea,uuid,bigint,jsonb) FROM PUBLIC;
