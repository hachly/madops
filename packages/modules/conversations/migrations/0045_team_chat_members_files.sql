-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE team_chats DROP CONSTRAINT team_chats_member_ids_check;
ALTER TABLE team_chats ADD CONSTRAINT team_chats_member_ids_check CHECK (cardinality(member_ids) BETWEEN 1 AND 50);

ALTER TABLE team_chat_messages ADD COLUMN file_ids uuid[] NOT NULL DEFAULT '{}' CHECK (cardinality(file_ids) <= 5);
ALTER TABLE team_chat_messages DROP CONSTRAINT team_chat_messages_body_check;
ALTER TABLE team_chat_messages ADD CONSTRAINT team_chat_messages_body_check CHECK (char_length(body) <= 10000 AND (body <> '' OR cardinality(file_ids) > 0));
