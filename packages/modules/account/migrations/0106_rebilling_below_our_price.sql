-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.rebilling_settings ADD CONSTRAINT rebilling_settings_markup_not_negative CHECK (markup_bps IS NULL OR markup_bps >= 0) NOT VALID;
