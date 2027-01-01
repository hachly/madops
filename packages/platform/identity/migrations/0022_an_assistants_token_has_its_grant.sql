-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE identity.mcp_sign_ins ADD COLUMN grant_id uuid;

CREATE TABLE identity.grant_sessions (
  host text NOT NULL,
  session text NOT NULL CHECK (btrim(session) <> '' AND length(session) <= 200),
  grant_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (host, session)
);
ALTER TABLE identity.grant_sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.grant_sessions FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON identity.grant_sessions TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON identity.grant_sessions FROM PUBLIC;
