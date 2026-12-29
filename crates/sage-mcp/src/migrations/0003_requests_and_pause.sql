-- Existing agents can't ask for more permissions until the user turns it on.
ALTER TABLE sage_agents ADD COLUMN can_request_permissions INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sage_agents ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;
