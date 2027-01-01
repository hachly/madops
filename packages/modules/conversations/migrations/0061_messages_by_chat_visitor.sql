-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX messages_by_chat_visitor ON messages (sub_account_id, channel_account_id, (CASE WHEN direction = 'inbound' THEN from_address ELSE to_addresses[1] END), at, id) WHERE channel = 'live-chat';
