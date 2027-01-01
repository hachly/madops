-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE channel_handles ADD COLUMN opened_from jsonb;
ALTER TABLE channel_handles ADD COLUMN opened_at timestamptz;
