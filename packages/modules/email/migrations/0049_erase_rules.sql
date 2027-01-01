-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO tenancy.erase_rules (relation, col, rule, why) VALUES
  ('public.email_suppressions', 'address', 'kept', 'An opt-out or a bounce holds only while its address is known.'),
  ('public.email_preferences', 'address', 'kept', 'An opt-out holds only while its address is known.');
