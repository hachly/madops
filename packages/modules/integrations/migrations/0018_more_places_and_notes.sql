-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE integration_connections ADD COLUMN approved_by text CHECK (length(approved_by) BETWEEN 1 AND 200);
ALTER TABLE integration_connections ADD COLUMN more_places jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(more_places) = 'object');
ALTER TABLE integration_connections ADD COLUMN unheard_places jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(unheard_places) = 'object');
CREATE INDEX integration_connections_approved_by ON integration_connections (provider, approved_by) WHERE status = 'connected';

CREATE TABLE integration_notes (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  key text NOT NULL CHECK (length(key) BETWEEN 1 AND 500),
  note jsonb NOT NULL CHECK (jsonb_typeof(note) = 'object'),
  noted_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (sub_account_id, account_id, key),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);

CREATE TABLE integration_hooks (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  connection_id uuid NOT NULL,
  place text NOT NULL CHECK (length(place) BETWEEN 1 AND 200),
  remote_id text CHECK (length(remote_id) BETWEEN 1 AND 200),
  asked_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);
CREATE UNIQUE INDEX integration_hooks_id ON integration_hooks (id);
CREATE INDEX integration_hooks_connection ON integration_hooks (sub_account_id, account_id, connection_id);

ALTER TABLE integration_notes ENABLE ROW LEVEL SECURITY;
ALTER TABLE integration_notes FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON integration_notes TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON integration_notes TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE, DELETE ON integration_notes TO mados_app;

ALTER TABLE integration_hooks ENABLE ROW LEVEL SECURITY;
ALTER TABLE integration_hooks FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON integration_hooks TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON integration_hooks TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE, DELETE ON integration_hooks TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.integration_notes', 'moves', 'The Sub-account''s connected work apps and what was made in them go with it.'),
  ('public.integration_hooks', 'moves', 'The Sub-account''s connected work apps and what was made in them go with it.');
