-- The access level the user fixed the agent to. Null if its permissions were chosen one by one.
ALTER TABLE sage_agents ADD COLUMN level_json TEXT;
