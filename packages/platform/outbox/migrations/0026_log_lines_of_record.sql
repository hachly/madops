-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

COMMIT;
--> statement-breakpoint
SELECT set_config('mados.lock_timeout_before', current_setting('lock_timeout'), false), set_config('lock_timeout', '0', false);
--> statement-breakpoint
DROP INDEX CONCURRENTLY IF EXISTS public.activity_log_lines_of_record;
--> statement-breakpoint
CREATE INDEX CONCURRENTLY activity_log_lines_of_record ON public.activity_log_lines (account_id, record_id);
--> statement-breakpoint
SELECT set_config('lock_timeout', current_setting('mados.lock_timeout_before'), false);
--> statement-breakpoint
BEGIN;
