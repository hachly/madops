-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.variants ADD COLUMN image_url text;

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('payments.variants', 'image_url', 'The address of a variant''s picture, shown to everyone in the store and on the pay page; it opens a picture and nothing else.', false);
