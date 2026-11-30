-- Templates prepare a fixed draft. Neither a template nor a publisher change
-- updates any saved review, published terms or customer hold.
CREATE TABLE relay_hosted.text_tariff_templates (
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations,
    layer text COLLATE "C" NOT NULL CHECK (layer IN ('global','publisher','model','variant')),
    target text COLLATE "C" NOT NULL,
    revision bigint NOT NULL CHECK (revision>0),
    rates jsonb NOT NULL,
    PRIMARY KEY (installation_id,layer,target),
    CHECK (jsonb_typeof(rates)='object' AND relay_hosted.valid_text_rates(
        '{"input":"0.000000000000","cached":"0.000000000000","output":"0.000000000000"}'::jsonb || rates))
);
REVOKE ALL ON TABLE relay_hosted.text_tariff_templates FROM PUBLIC;

-- The only metered variant today is standard text Responses, with no
-- independently metered context band. Its key must not become another
-- variant's default when new meters are introduced.
CREATE FUNCTION relay_hosted.text_tariff_keys(iid uuid, model_id text)
RETURNS TABLE(precedence integer,layer text,target text) LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT 1,'global',''
    UNION ALL SELECT 2,'publisher',p.publisher FROM relay_hosted.reference_publishers p
        WHERE (p.installation_id,p.model)=($1,$2)
    UNION ALL SELECT 3,'model',$2
    UNION ALL SELECT 4,'variant','responses:standard:'||$2
$$;

CREATE FUNCTION relay_hosted.owner_text_tariff_templates(origin text,tag bytea,item uuid)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; model_id text;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT h.id,i.model INTO iid,model_id FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.text_inventory i ON i.scope_id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND i.id=item;
    IF NOT FOUND THEN RETURN jsonb_build_object('result','missing'); END IF;
    RETURN (
        WITH layers AS (
            SELECT k.*,coalesce(t.revision,0)::text AS revision,coalesce(t.rates,'{}') AS rates
            FROM relay_hosted.text_tariff_keys(iid,model_id) k
            LEFT JOIN relay_hosted.text_tariff_templates t ON (t.installation_id,t.layer,t.target)=(iid,k.layer,k.target)
        ), effective AS (
            SELECT DISTINCT ON (p.key) p.key,p.value FROM layers l
            CROSS JOIN LATERAL jsonb_each(l.rates) p ORDER BY p.key,l.precedence DESC
        )
        SELECT jsonb_build_object('result','ok',
            'layers',(SELECT jsonb_agg(jsonb_build_object(
                'layer',l.layer,'target',l.target,'revision',l.revision,'rates',l.rates) ORDER BY l.precedence) FROM layers l),
            'resolved',coalesce((SELECT jsonb_object_agg(p.key,p.value) FROM effective p),'{}'))
    );
END $$;

CREATE FUNCTION relay_hosted.change_text_tariff_template(origin text,tag bytea,item uuid,
    layer_id text,target_id text,rev bigint,data jsonb)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; model_id text; saved bigint;
BEGIN
    IF rev NOT BETWEEN 0 AND 9223372036854775806 OR NOT (jsonb_typeof(data)='object'
        AND relay_hosted.valid_text_rates(
            '{"input":"0.000000000000","cached":"0.000000000000","output":"0.000000000000"}'::jsonb || data))
        THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id,i.model INTO iid,model_id FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id AND s.mode='qualification'
        JOIN relay_hosted.text_inventory i ON i.scope_id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND i.id=item;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    -- The metadata importer takes the same layout lock before changing publishers.
    PERFORM FROM relay_hosted.model_display_layout WHERE installation_id=iid FOR SHARE;
    IF NOT EXISTS(SELECT FROM relay_hosted.text_tariff_keys(iid,model_id) k
        WHERE (k.layer,k.target)=(layer_id,target_id)) THEN RETURN 'conflict'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-tariff:'||iid::text||':'||layer_id||':'||target_id,0));
    SELECT t.revision INTO saved FROM relay_hosted.text_tariff_templates t
        WHERE (t.installation_id,t.layer,t.target)=(iid,layer_id,target_id);
    IF coalesce(saved,0)<>rev THEN RETURN 'conflict'; END IF;
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    INSERT INTO relay_hosted.text_tariff_templates VALUES(iid,layer_id,target_id,rev+1,data)
        ON CONFLICT (installation_id,layer,target) DO UPDATE SET revision=excluded.revision,rates=excluded.rates;
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.text_tariff_keys(uuid,text),
    relay_hosted.owner_text_tariff_templates(text,bytea,uuid),
    relay_hosted.change_text_tariff_template(text,bytea,uuid,text,text,bigint,jsonb) FROM PUBLIC;
