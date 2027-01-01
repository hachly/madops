-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ai_agent_log ADD COLUMN timeline jsonb NOT NULL DEFAULT '[]';
ALTER TABLE ai_voice_calls ADD COLUMN purpose text;
