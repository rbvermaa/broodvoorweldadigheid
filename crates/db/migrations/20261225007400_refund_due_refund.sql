-- A payment marked refund due (ADR 0012) can now be refunded from the back office, but
-- only in full and only once: one refund row for its whole amount. Reports keep skipping
-- refund due payments and their refunds, which were never a sale.
CREATE OR REPLACE FUNCTION check_refund_amount() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    paid bigint;
    due boolean;
    others bigint;
BEGIN
    SELECT amount_cents, refund_due INTO paid, due FROM payment
    WHERE id = NEW.payment_id AND status = 'paid'
    FOR UPDATE;
    IF paid IS NULL THEN
        RAISE EXCEPTION 'payment % is not a paid payment', NEW.payment_id
            USING ERRCODE = 'check_violation';
    END IF;
    IF due AND (NEW.amount_cents <> paid OR NEW.refunded_before_cents <> 0) THEN
        RAISE EXCEPTION 'payment % is refund due and is refunded in full only', NEW.payment_id
            USING ERRCODE = 'check_violation';
    END IF;
    SELECT COALESCE(sum(amount_cents), 0) INTO others FROM refund
    WHERE payment_id = NEW.payment_id AND id <> NEW.id;
    IF others + NEW.amount_cents > paid THEN
        RAISE EXCEPTION 'refunds of payment % exceed what was paid', NEW.payment_id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

INSERT INTO email_kind (kind) VALUES ('refund_done'), ('staff_refund_due');
