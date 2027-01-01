-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

COMMIT;
--> statement-breakpoint
SELECT set_config('mados.lock_timeout_before', current_setting('lock_timeout'), false), set_config('lock_timeout', '0', false);
--> statement-breakpoint
DROP INDEX CONCURRENTLY IF EXISTS public.platform_objects_key_hash;
--> statement-breakpoint
CREATE INDEX CONCURRENTLY platform_objects_key_hash ON public.platform_objects ((data ->> 'secretHash')) WHERE kind = 'key' AND deleted_at IS NULL;
--> statement-breakpoint
DROP INDEX CONCURRENTLY IF EXISTS public.platform_objects_key_previous_hash;
--> statement-breakpoint
CREATE INDEX CONCURRENTLY platform_objects_key_previous_hash ON public.platform_objects ((data ->> 'previousSecretHash')) WHERE kind = 'key' AND deleted_at IS NULL;
--> statement-breakpoint
SELECT set_config('lock_timeout', current_setting('mados.lock_timeout_before'), false);
--> statement-breakpoint
BEGIN;
