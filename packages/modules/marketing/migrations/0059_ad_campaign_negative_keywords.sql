-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_campaigns ADD COLUMN negative_keywords jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(negative_keywords) = 'array');
