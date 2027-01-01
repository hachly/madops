-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX messages_by_ticket ON messages (sub_account_id, ticket_id, at, id) WHERE ticket_id IS NOT NULL;
