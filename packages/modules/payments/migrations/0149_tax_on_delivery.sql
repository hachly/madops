-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.tax_rates ADD COLUMN on_delivery boolean NOT NULL DEFAULT false;

ALTER TABLE payments.settings ADD COLUMN automatic_tax_on_delivery boolean;
UPDATE payments.settings SET automatic_tax_on_delivery = false WHERE automatic_tax AND automatic_tax_on_delivery IS NULL;

ALTER TABLE payments.orders ADD COLUMN delivery_tax jsonb CHECK (jsonb_typeof(delivery_tax) = 'array');
