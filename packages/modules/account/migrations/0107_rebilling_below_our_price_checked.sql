-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.rebilling_settings VALIDATE CONSTRAINT rebilling_settings_markup_not_negative;
ALTER TABLE public.rebilling_settings DROP CONSTRAINT rebilling_settings_markup_bps_check;
