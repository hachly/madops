-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE integration_connections ADD COLUMN place_records jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(place_records) = 'object');
