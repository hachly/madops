-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX bookings_by_end ON bookings
  (sub_account_id, (coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END)));

CREATE INDEX booking_series_by_start ON bookings (sub_account_id, start_at, id) WHERE recurrence IS NOT NULL;
