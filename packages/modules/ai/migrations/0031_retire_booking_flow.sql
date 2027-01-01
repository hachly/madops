-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE ai_agents SET draft = jsonb_set(draft, '{voice}', (draft -> 'voice') - 'flow') WHERE draft -> 'voice' ? 'flow';
UPDATE ai_agent_versions SET definition = jsonb_set(definition, '{voice}', (definition -> 'voice') - 'flow') WHERE definition -> 'voice' ? 'flow';
UPDATE ai_agents SET draft = jsonb_set(draft, '{instructions,flow}', 'null'::jsonb) WHERE draft -> 'instructions' -> 'flow' ->> 'off' = 'true';
UPDATE ai_agent_versions SET definition = jsonb_set(definition, '{instructions,flow}', 'null'::jsonb) WHERE definition -> 'instructions' -> 'flow' ->> 'off' = 'true';
