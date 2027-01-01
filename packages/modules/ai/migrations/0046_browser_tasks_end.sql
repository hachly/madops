-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE ai_computer_tasks SET status = 'failed', ended_at = now(), report = 'It was cut off.' WHERE status = 'running';
DELETE FROM engine.scheduled_event WHERE tool = 'computer-use.tasks.log';
