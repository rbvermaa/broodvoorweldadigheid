CREATE TABLE webhook_failures (
    bakery_date date PRIMARY KEY,
    failures bigint NOT NULL CHECK (failures > 0)
);
