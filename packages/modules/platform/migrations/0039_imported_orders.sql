-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.platform_import_rows DROP CONSTRAINT platform_import_rows_kind_check;
ALTER TABLE public.platform_import_rows ADD CONSTRAINT platform_import_rows_kind_check CHECK (kind IN ('message', 'call', 'booking', 'payment', 'order', 'opt-out'));
