-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE email_messages
  ADD COLUMN send_html text,
  ADD COLUMN send_text text;

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('public.email_messages', 'send_html', 'An email''s whole HTML, kept only for its send and cleared once it settles: its links into the app''s pages carry their bearer values (a signing or pay link), which html holds masked.', true),
  ('public.email_messages', 'send_text', 'An email''s whole text, kept only for its send and cleared once it settles: its links into the app''s pages carry their bearer values (a signing or pay link), which text holds masked.', true);
