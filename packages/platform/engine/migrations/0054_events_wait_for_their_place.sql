-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE engine.held_event (
  position bigint GENERATED ALWAYS AS IDENTITY,
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  event_id uuid NOT NULL,
  tool text NOT NULL,
  type text NOT NULL,
  record_kind text,
  record_id uuid,
  occurred_at timestamptz NOT NULL,
  caused_at timestamptz,
  tries integer NOT NULL DEFAULT 0,
  first_failed_at timestamptz,
  run_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, event_id, tool),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES public.sub_accounts (id, account_id) DEFERRABLE
);
CREATE INDEX held_event_in_order ON engine.held_event (sub_account_id, account_id, position);
ALTER TABLE engine.held_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE engine.held_event FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON engine.held_event TO mados_migrator USING (true) WITH CHECK (true);
