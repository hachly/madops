-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.shipping_rates ADD COLUMN postal_codes text[], ADD COLUMN days text[], ADD COLUMN cutoff text;

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('payments.shipping_rates', 'postal_codes', 'The ZIP or postal codes a delivery rate serves, which the shop''s checkout shows to anyone.', false);
