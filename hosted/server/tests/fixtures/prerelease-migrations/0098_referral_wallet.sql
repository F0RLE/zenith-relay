CREATE TABLE relay_hosted.referral_api_balances (
    workspace_id uuid PRIMARY KEY REFERENCES relay_hosted.wallets,
    available bigint NOT NULL DEFAULT 0 CHECK (available>=0),
    reversal_due bigint NOT NULL DEFAULT 0 CHECK (reversal_due>=0)
);

CREATE TABLE relay_hosted.referral_request_holds (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests,
    amount bigint NOT NULL CHECK (amount>0)
);

CREATE TABLE relay_hosted.referral_api_entries (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES relay_hosted.wallets,
    kind text NOT NULL CHECK (kind IN ('referral_welcome','referral_transfer','referral_reversal')),
    amount bigint NOT NULL CHECK (amount<>0 AND (amount<0)=(kind='referral_reversal')),
    UNIQUE(workspace_id,id)
);
CREATE TRIGGER immutable_referral_api_entry BEFORE UPDATE OR DELETE ON relay_hosted.referral_api_entries
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

ALTER TABLE relay_hosted.ledger_accounts DROP CONSTRAINT ledger_accounts_check,
    ADD CHECK ((workspace_id IS NOT NULL AND account_kind IN ('customer_available','customer_reserved','customer_refund_reserved'))
        OR (workspace_id IS NULL AND account_kind IN ('payment_clearing','inference_revenue','referral_expense')));
INSERT INTO relay_hosted.ledger_accounts(account_kind) VALUES ('referral_expense');

ALTER TABLE relay_hosted.journal_transactions DROP CONSTRAINT journal_transaction_subject,
    ADD COLUMN referral_entry_id uuid UNIQUE,
    ADD FOREIGN KEY (workspace_id,referral_entry_id) REFERENCES relay_hosted.referral_api_entries(workspace_id,id),
    ADD CONSTRAINT journal_transaction_subject CHECK (
        num_nonnulls(payment_id,request_id,refund_id,referral_entry_id)=1 AND (
            (operation_kind='payment_credit' AND payment_id IS NOT NULL)
            OR (operation_kind IN ('request_hold','request_close','request_credit') AND request_id IS NOT NULL)
            OR (operation_kind IN ('refund_hold','refund_paid','refund_release') AND refund_id IS NOT NULL)
            OR (operation_kind IN ('referral_welcome','referral_transfer','referral_reversal') AND referral_entry_id IS NOT NULL)
        )
    );

CREATE FUNCTION relay_hosted.referral_api_lines(entry uuid, label text)
RETURNS TABLE(seq smallint,account uuid,amount bigint) LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT x.seq,a.id,x.amount FROM relay_hosted.referral_api_entries e CROSS JOIN LATERAL (VALUES
        (1::smallint,e.workspace_id,'customer_available',e.amount),
        (2::smallint,NULL::uuid,'referral_expense',-e.amount)
    ) x(seq,space,kind,amount)
    JOIN relay_hosted.ledger_accounts a ON a.workspace_id IS NOT DISTINCT FROM x.space AND a.account_kind=x.kind
    WHERE e.id=entry AND e.kind=label
$$;

CREATE OR REPLACE FUNCTION relay_hosted.check_request_postings()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE j relay_hosted.journal_transactions; jid uuid;
BEGIN
    IF TG_TABLE_NAME='journal_transactions' THEN jid:=NEW.id; ELSE jid:=NEW.transaction_id; END IF;
    SELECT * INTO STRICT j FROM relay_hosted.journal_transactions WHERE id=jid;
    IF j.referral_entry_id IS NOT NULL THEN
        IF (SELECT count(*) FROM relay_hosted.journal_postings WHERE transaction_id=jid)<>2
            OR EXISTS (SELECT FROM relay_hosted.referral_api_lines(j.referral_entry_id,j.operation_kind) e
                FULL JOIN (SELECT * FROM relay_hosted.journal_postings WHERE transaction_id=jid) a
                ON (e.seq,e.account,e.amount)=(a.sequence,a.account_id,a.amount_micro_usd)
                WHERE e.seq IS NULL OR a.sequence IS NULL) THEN
            RAISE EXCEPTION USING ERRCODE='23514',MESSAGE='invalid referral postings'; END IF;
    ELSIF j.operation_kind='payment_credit' THEN
        IF EXISTS (SELECT FROM relay_hosted.journal_postings WHERE transaction_id=jid AND sequence>2) THEN
            RAISE EXCEPTION USING ERRCODE='23514',MESSAGE='extra payment posting'; END IF;
    ELSIF j.refund_id IS NOT NULL THEN
        IF (SELECT count(*) FROM relay_hosted.journal_postings WHERE transaction_id=jid)<>2
            OR EXISTS (SELECT FROM relay_hosted.refund_lines(j.refund_id,j.operation_kind) e
                FULL JOIN (SELECT * FROM relay_hosted.journal_postings WHERE transaction_id=jid) a
                ON (e.seq,e.account,e.amount)=(a.sequence,a.account_id,a.amount_micro_usd)
                WHERE e.seq IS NULL OR a.sequence IS NULL) THEN
            RAISE EXCEPTION USING ERRCODE='23514',MESSAGE='invalid refund postings'; END IF;
    ELSIF (j.operation_kind='request_credit' AND NOT EXISTS (
        SELECT FROM relay_hosted.text_customer_credits c WHERE c.request_id=j.request_id
    )) OR EXISTS (SELECT FROM relay_hosted.request_lines(j.request_id,j.operation_kind) e
        FULL JOIN (SELECT * FROM relay_hosted.journal_postings WHERE transaction_id=jid) a
        ON (e.seq,e.account,e.amount)=(a.sequence,a.account_id,a.amount_micro_usd)
        WHERE e.seq IS NULL OR a.sequence IS NULL) THEN
        RAISE EXCEPTION USING ERRCODE='23514',MESSAGE='invalid request postings';
    END IF;
    RETURN NULL;
END $$;

-- Callers already hold the API wallet row. Each movement has a balanced receipt.
CREATE FUNCTION relay_hosted.post_referral_api_entry(space uuid, label text, delta bigint)
RETURNS uuid LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE entry uuid; receipt uuid;
BEGIN
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd+delta,revision=w.revision+1
        WHERE w.workspace_id=space AND w.available_micro_usd::numeric+delta BETWEEN 0
            AND 9223372036854775807-w.reserved_micro_usd;
    IF NOT FOUND THEN RAISE EXCEPTION USING ERRCODE='RH002',MESSAGE='wallet capacity exceeded'; END IF;
    INSERT INTO relay_hosted.referral_api_entries(workspace_id,kind,amount) VALUES(space,label,delta) RETURNING id INTO entry;
    INSERT INTO relay_hosted.journal_transactions(workspace_id,operation_kind,referral_entry_id)
        VALUES(space,label,entry) RETURNING id INTO receipt;
    INSERT INTO relay_hosted.journal_postings(transaction_id,sequence,account_id,amount_micro_usd)
        SELECT receipt,seq,account,amount FROM relay_hosted.referral_api_lines(entry,label);
    RETURN receipt;
END $$;

CREATE FUNCTION relay_hosted.recover_referral_api_credit(space uuid)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE recovered bigint;
BEGIN
    SELECT least(available,reversal_due) INTO recovered FROM relay_hosted.referral_api_balances WHERE workspace_id=space;
    IF NOT FOUND OR recovered=0 THEN RETURN; END IF;
    UPDATE relay_hosted.referral_api_balances SET available=available-recovered,reversal_due=reversal_due-recovered
        WHERE workspace_id=space;
    PERFORM relay_hosted.post_referral_api_entry(space,'referral_reversal',-recovered);
END $$;

CREATE FUNCTION relay_hosted.credit_referral_api(space uuid,label text,amount bigint)
RETURNS uuid LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE receipt uuid;
BEGIN
    receipt:=relay_hosted.post_referral_api_entry(space,label,amount);
    INSERT INTO relay_hosted.referral_api_balances(workspace_id,available) VALUES(space,amount)
        ON CONFLICT (workspace_id) DO UPDATE SET available=referral_api_balances.available+excluded.available;
    PERFORM relay_hosted.recover_referral_api_credit(space);
    RETURN receipt;
END $$;

-- A spent welcome credit can be offset only against noncash credit, never a top-up.
CREATE TABLE relay_hosted.referral_welcome_balances (
    payment_id uuid PRIMARY KEY REFERENCES relay_hosted.referral_payments,
    amount bigint NOT NULL CHECK (amount BETWEEN 0 AND 15000000)
);

CREATE FUNCTION relay_hosted.sync_referral_welcome(invoice uuid,space uuid,sponsor uuid)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE previous bigint; current_credit bigint;
BEGIN
    SELECT amount INTO previous FROM relay_hosted.referral_welcome_balances WHERE payment_id=invoice;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT CASE WHEN p.frozen THEN 0 ELSE p.welcome END INTO STRICT current_credit
    FROM relay_hosted.referral_posted_payments(sponsor) p WHERE p.payment_id=invoice;
    IF previous=current_credit THEN RETURN; END IF;
    UPDATE relay_hosted.referral_welcome_balances SET amount=current_credit WHERE payment_id=invoice;
    IF current_credit<previous THEN
        UPDATE relay_hosted.referral_api_balances SET reversal_due=reversal_due+previous-current_credit WHERE workspace_id=space;
        PERFORM relay_hosted.recover_referral_api_credit(space);
    ELSE
        PERFORM relay_hosted.credit_referral_api(space,'referral_welcome',current_credit-previous);
    END IF;
END $$;

CREATE FUNCTION relay_hosted.record_referral_journal()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE a relay_hosted.customer_referrals; credit bigint; invoice uuid; bonus bigint; saved bigint; delta bigint; effective_at timestamptz;
BEGIN
    IF NEW.operation_kind='payment_credit' THEN
        SELECT i.credit_micro_usd INTO credit FROM relay_hosted.payment_intents i
        JOIN relay_hosted.merchant_bindings m ON m.id=i.merchant_binding_id
        WHERE i.id=NEW.payment_id AND m.environment='live';
        IF NOT FOUND THEN RETURN NULL; END IF;
        SELECT * INTO a FROM relay_hosted.customer_referrals WHERE invited_workspace_id=NEW.workspace_id
            AND attributed_at<=NEW.created_at;
        IF NOT FOUND THEN RETURN NULL; END IF;
        PERFORM relay_hosted.lock_referral_account(a.inviter_workspace_id);
        effective_at:=clock_timestamp();
        bonus:=relay_hosted.referral_welcome_amount(NEW.workspace_id,credit);
        INSERT INTO relay_hosted.referral_payments(payment_id,invited_workspace_id,reward_bps,welcome_bps,releases_at)
            VALUES(NEW.payment_id,NEW.workspace_id,relay_hosted.referral_level(a.inviter_workspace_id,
                relay_hosted.referral_volume(a.inviter_workspace_id,effective_at)),CASE WHEN bonus>0 THEN a.welcome_bps ELSE 0 END,
                effective_at+interval '168 hours');
        IF bonus>0 THEN
            INSERT INTO relay_hosted.referral_welcome_balances VALUES(NEW.payment_id,bonus);
            PERFORM relay_hosted.credit_referral_api(NEW.workspace_id,'referral_welcome',bonus);
        END IF;
    ELSIF NEW.operation_kind IN ('refund_hold','refund_paid','refund_release') THEN
        IF NEW.operation_kind='refund_hold' AND EXISTS (
            SELECT FROM relay_hosted.referral_api_balances b JOIN relay_hosted.wallets w USING(workspace_id)
            WHERE w.workspace_id=NEW.workspace_id AND b.available>w.available_micro_usd
        ) THEN RAISE EXCEPTION USING ERRCODE='RH004',MESSAGE='refund exceeds available cash'; END IF;
        SELECT f.payment_id INTO invoice FROM relay_hosted.payment_refunds f JOIN relay_hosted.referral_payments p ON p.payment_id=f.payment_id
            WHERE f.id=NEW.refund_id;
        IF NOT FOUND THEN RETURN NULL; END IF;
        SELECT * INTO STRICT a FROM relay_hosted.customer_referrals WHERE invited_workspace_id=NEW.workspace_id;
        PERFORM relay_hosted.lock_referral_account(a.inviter_workspace_id);
        PERFORM relay_hosted.sync_referral_welcome(invoice,NEW.workspace_id,a.inviter_workspace_id);
    ELSIF NEW.operation_kind='request_hold' THEN
        SELECT least(b.available,r.held) INTO saved FROM relay_hosted.referral_api_balances b
            JOIN relay_hosted.text_requests r USING(workspace_id) WHERE r.id=NEW.request_id;
        IF saved>0 THEN
            INSERT INTO relay_hosted.referral_request_holds VALUES(NEW.request_id,saved);
            UPDATE relay_hosted.referral_api_balances SET available=available-saved WHERE workspace_id=NEW.workspace_id;
        END IF;
    ELSIF NEW.operation_kind IN ('request_close','request_credit') THEN
        SELECT CASE WHEN NEW.operation_kind='request_close' THEN h.amount-least(h.amount,r.charged)
                    ELSE least(h.amount,r.charged)-least(h.amount,r.charged-c.amount_micro_usd) END INTO delta
        FROM relay_hosted.referral_request_holds h JOIN relay_hosted.text_requests r ON r.id=h.request_id
        LEFT JOIN relay_hosted.text_customer_credits c ON c.request_id=r.id
        WHERE h.request_id=NEW.request_id;
        IF delta>0 THEN
            UPDATE relay_hosted.referral_api_balances SET available=available+delta WHERE workspace_id=NEW.workspace_id;
            PERFORM relay_hosted.recover_referral_api_credit(NEW.workspace_id);
        END IF;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER referral_journal AFTER INSERT ON relay_hosted.journal_transactions
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.record_referral_journal();

REVOKE ALL ON FUNCTION relay_hosted.referral_api_lines(uuid,text),relay_hosted.post_referral_api_entry(uuid,text,bigint),
    relay_hosted.recover_referral_api_credit(uuid),relay_hosted.credit_referral_api(uuid,text,bigint),
    relay_hosted.sync_referral_welcome(uuid,uuid,uuid),relay_hosted.record_referral_journal() FROM PUBLIC;
