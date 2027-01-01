-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE opportunity_imports DROP CONSTRAINT opportunity_imports_status_check;
ALTER TABLE opportunity_imports ADD CONSTRAINT opportunity_imports_status_check CHECK (status IN ('queued', 'running', 'finished', 'cancelled'));
ALTER TABLE opportunity_imports
  ADD COLUMN content bytea,
  ADD COLUMN mapping jsonb,
  ADD COLUMN next_row integer NOT NULL DEFAULT 0 CHECK (next_row >= 0),
  ADD COLUMN told jsonb NOT NULL DEFAULT '[]',
  ADD COLUMN tally jsonb NOT NULL DEFAULT '[]',
  ADD COLUMN entry_id uuid,
  ADD COLUMN on_behalf_of text,
  ADD COLUMN permission_version bigint,
  ADD COLUMN surface text,
  ADD COLUMN approved boolean NOT NULL DEFAULT false,
  ADD COLUMN claimed_until timestamptz,
  ADD COLUMN error text,
  ADD COLUMN finished_at timestamptz;

CREATE INDEX opportunity_imports_to_run ON opportunity_imports (created_at) WHERE status IN ('queued', 'running');
