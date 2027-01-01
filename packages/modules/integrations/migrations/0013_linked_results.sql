-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE integration_connections ADD COLUMN own_id text;

ALTER TABLE integration_results
  ADD COLUMN record_kind text,
  ADD COLUMN record_id uuid,
  ADD COLUMN outside_id text,
  ADD COLUMN number text,
  ADD COLUMN state_id text,
  ADD COLUMN state text,
  ADD COLUMN state_kind text,
  ADD COLUMN state_at timestamptz,
  ADD COLUMN gone boolean NOT NULL DEFAULT false,
  ADD CONSTRAINT integration_results_linked CHECK ((record_id IS NULL) = (outside_id IS NULL) AND (record_id IS NULL) = (record_kind IS NULL));
CREATE UNIQUE INDEX integration_results_one_a_record ON integration_results (sub_account_id, account_id, connection_id, record_id) WHERE record_id IS NOT NULL AND NOT gone;
CREATE INDEX integration_results_outside ON integration_results (outside_id) WHERE outside_id IS NOT NULL;
GRANT UPDATE (link, number, state_id, state, state_kind, state_at, gone) ON integration_results TO mados_app;
INSERT INTO tenancy.merge_rules (relation, col, rule, why) VALUES
  ('public.integration_results', 'record_id', 'stays', 'Names a Ticket, which stays the same Ticket when its Contact is merged.');
