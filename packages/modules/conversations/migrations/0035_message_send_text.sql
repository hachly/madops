-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE messages
  ADD COLUMN send_body text,
  ADD COLUMN send_html text;

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('public.messages', 'send_body', 'An outbound message''s whole text, kept only for its send and cleared once it settles: its links into the app''s pages carry their bearer values (a signing or pay link), which body holds masked.', true),
  ('public.messages', 'send_html', 'An outbound email''s whole HTML, kept only for its send and cleared once it settles: its links into the app''s pages carry their bearer values (a signing or pay link), which html holds masked.', true);
