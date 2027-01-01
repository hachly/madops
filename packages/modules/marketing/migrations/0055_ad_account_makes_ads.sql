-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_accounts ADD COLUMN makes_ads text NOT NULL DEFAULT 'unverified' CHECK (makes_ads IN ('yes', 'unverified', 'no'));
