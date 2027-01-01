-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE outbox_reserved_events SET principals = array_append(principals, 'provider'),
  why = 'Sends a new booking''s confirmations as the Sub-account: only Calendars raises it, when a booking is made or the provider''s signed event paid a held one, and each confirmation goes once per booking.'
 WHERE event_type = 'calendars.booking.created' AND NOT ('provider' = ANY (principals));
