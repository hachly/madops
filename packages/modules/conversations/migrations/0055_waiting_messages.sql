-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX messages_waiting_inbound ON messages (sub_account_id, account_id, conversation_id, at)
  WHERE direction = 'inbound' AND kind IN ('message', 'voicemail') AND deleted_at IS NULL
    AND NOT (mailbox_id IS NOT NULL AND author_kind IS NULL);

CREATE INDEX messages_waiting_replies ON messages (sub_account_id, conversation_id, at)
  WHERE direction = 'outbound' AND deleted_at IS NULL
    AND NOT (mailbox_id IS NOT NULL AND author_kind IS NULL) AND coalesce(author_kind, '') <> 'live-chat';
