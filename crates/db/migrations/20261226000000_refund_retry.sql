-- When the tick sends a refund again after a temporary provider error (ADR 0028). NULL
-- when no automatic retry is due: the refund is done, refused, or out of retries.
ALTER TABLE refund ADD COLUMN retry_at timestamptz;
