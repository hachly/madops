-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('live-ai-agents.waiting.tell', 'Tell the people a conversation waits for that an AI agent asked for them.',
   '{live-ai-agents.handoff}', '{live-ai-agent}'),
  ('live-ai-agents.back.due', 'An AI agent answers what came while a person of the team had the conversation.',
   '{live-ai-agents.turns.run}', '{live-ai-agent}');
