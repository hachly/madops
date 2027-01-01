-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE bookings ADD COLUMN outside_calendar jsonb;

UPDATE bookings b SET outside_calendar = jsonb_build_object('connection', r.connection, 'calendar', r.calendar)
  FROM (
    SELECT DISTINCT ON (o.sub_account_id, o.data->>'userId') o.sub_account_id, o.data->>'userId' AS user_id, o.id AS connection, c->>'id' AS calendar
      FROM calendar_objects o, jsonb_array_elements(o.data->'calendars') AS c
     WHERE o.kind = 'calendar-connection' AND o.deleted_at IS NULL AND o.data->>'kind' = 'calendar'
       AND o.data->>'status' IN ('connected', 'broken') AND (c->>'receivesBookings')::boolean
     ORDER BY o.sub_account_id, o.data->>'userId', o.created_at, o.id
  ) r
 WHERE b.sub_account_id = r.sub_account_id AND b.user_ids[1]::text = r.user_id AND b.outside_calendar IS NULL
   AND (b.outside_event_id IS NOT NULL OR b.outside_event_ids <> '{}'::jsonb);
