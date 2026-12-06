-- The shop's own drop alerts are off until the owner switches them on (F9a, ADR 0065).
ALTER TABLE company ALTER COLUMN drop_alerts SET DEFAULT false;
UPDATE company SET drop_alerts = false;
