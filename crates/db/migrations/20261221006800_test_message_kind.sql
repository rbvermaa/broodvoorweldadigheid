-- `cli mail test` (ADR 0068). The message is never queued; the row keeps the table equal
-- to the kinds in code (ADR 0044).
INSERT INTO email_kind (kind) VALUES ('test_message');
