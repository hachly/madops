-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('assistant.account.jobs.step', 'A long in-app assistant answer outside any Sub-account going on: its next step, or the one a step that died left planned.',
   '{assistant.messages.send,assistant.account.jobs.step,assistant.messages.stop}');
