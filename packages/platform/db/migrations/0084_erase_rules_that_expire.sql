-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO tenancy.erase_rules (relation, col, rule, why) VALUES
  ('engine.history', 'detail', 'kept', 'What a run did, day by day; each day is dropped after 90 days.'),
  ('public.tool_operations', 'result', 'kept', 'The answer to a repeated call, deleted when its operation id expires.'),
  ('payments.payouts', 'recipient_name', 'kept', 'Money paid out: who it went to is part of the business''s books.'),
  ('payments.payouts', 'recipient_email', 'kept', 'Money paid out: who it went to is part of the business''s books.'),
  ('recovery.journal', 'ref', 'kept', 'An opt-out names its address, so a restore keeps to it.');
