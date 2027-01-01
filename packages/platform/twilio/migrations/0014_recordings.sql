-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE twilio.recordings (
  recording_sid text PRIMARY KEY CHECK (recording_sid ~ '^RE[0-9a-f]{32}$'),
  account_sid text NOT NULL CHECK (account_sid ~ '^AC[0-9a-f]{32}$'),
  call_id uuid NOT NULL,
  sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
  created_at timestamptz NOT NULL DEFAULT now(),
  tried_at timestamptz,
  tries int NOT NULL DEFAULT 0
);

ALTER TABLE twilio.recordings ENABLE ROW LEVEL SECURITY;
ALTER TABLE twilio.recordings FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON twilio.recordings TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON twilio.recordings FROM PUBLIC;
