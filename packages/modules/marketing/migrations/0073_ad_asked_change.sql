-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ads ADD COLUMN asked_change jsonb CHECK (jsonb_typeof(asked_change) = 'object');
