-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.shipping_rates ADD COLUMN steps jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(steps) = 'array');

ALTER TABLE payments.sequences DROP CONSTRAINT sequences_kind_check;
ALTER TABLE payments.sequences ADD CONSTRAINT sequences_kind_check CHECK (kind IN ('invoice', 'estimate', 'order', 'receipt'));
