-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE bulk_jobs SET started_with = CASE source ->> 'module' WHEN 'marketing' THEN 'email-campaigns.schedule' ELSE 'memberships.posts.create' END
 WHERE status IN ('scheduled', 'queued', 'running', 'waiting') AND action ->> 'type' = 'send' AND started_with IS NULL AND sender_tool IS NULL
   AND source ->> 'module' IN ('marketing', 'memberships');
