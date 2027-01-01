-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE membership_videos ADD COLUMN purged_at timestamptz;

CREATE TABLE membership_removals (
  folder text PRIMARY KEY CHECK (folder ~ '^(sub-accounts/[0-9a-f-]{36}(/videos/[0-9a-f-]{36})?|live-recordings/[^/]{8,})/$'),
  what text NOT NULL,
  sub_account uuid NOT NULL,
  files bigint,
  bytes bigint,
  removed_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX membership_removals_due ON membership_removals (what, created_at) WHERE removed_at IS NULL;
ALTER TABLE membership_removals ENABLE ROW LEVEL SECURITY;
ALTER TABLE membership_removals FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON membership_removals TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON membership_removals FROM PUBLIC;
