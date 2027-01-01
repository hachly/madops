-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ai_calls ADD COLUMN reported_grounding_queries integer CHECK (reported_grounding_queries >= 0);

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.ai_grounded_answers', 'dropped', 'A grounded answer belongs to the person who asked under the old Account and is kept only for that search receipt.');
