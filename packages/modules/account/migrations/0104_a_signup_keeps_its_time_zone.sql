-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.plan_signups ADD COLUMN time_zone text;
GRANT INSERT (time_zone) ON public.plan_signups TO mados_app;
