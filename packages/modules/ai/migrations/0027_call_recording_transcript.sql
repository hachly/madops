-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ai_agent_log ADD COLUMN heard jsonb;

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('live-ai-agents.calls.transcribe', 'An AI call''s recording, kept: what it says is written on the call''s log entry beside what the live model heard.',
   '{live-ai-agents.calls.recorded}', '{provider}');
