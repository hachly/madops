-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE contact_imports SET results = regexp_replace(results::text, ' \([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\)', '', 'g')::jsonb
WHERE results::text ~ 'Contact( row [0-9]+ adds)? \([0-9a-f]{8}-';
