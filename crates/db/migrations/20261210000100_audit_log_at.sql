-- The bake journal reads status changes, versions taken into use and approvals from the
-- audit log by time (ADR 0058).
CREATE INDEX audit_log_entity_action_at_idx ON audit_log (entity, action, at);
