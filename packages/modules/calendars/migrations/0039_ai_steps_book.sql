-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE outbox_reserved_events SET principals = array_append(principals, 'workflow-ai-step')
 WHERE event_type = 'calendars.booking.created' AND NOT ('workflow-ai-step' = ANY (principals));
