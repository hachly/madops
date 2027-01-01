-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE bookings ADD COLUMN outside_event_ids jsonb NOT NULL DEFAULT '{}'::jsonb;
ALTER TABLE bookings ADD COLUMN outside_event_at jsonb NOT NULL DEFAULT '{}'::jsonb;

UPDATE bookings SET synced_at = NULL, sync_attempts = 0
 WHERE recurrence IS NOT NULL AND status <> 'cancelled' AND coalesce(series_end_at, end_at) > now() - interval '1 day';
