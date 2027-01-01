-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.accounts ADD COLUMN processing_fee jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(processing_fee) = 'object');
GRANT UPDATE (processing_fee) ON payments.accounts TO mados_app;

ALTER TABLE payments.payments
  ADD COLUMN fee_micros bigint NOT NULL DEFAULT 0 CHECK (fee_micros >= 0),
  ADD COLUMN fee_refunded_micros bigint NOT NULL DEFAULT 0 CHECK (fee_refunded_micros >= 0),
  ADD CONSTRAINT payments_fee_within_amount CHECK (fee_micros + tip_micros <= amount_micros),
  ADD CONSTRAINT payments_fee_refunded_within_fee CHECK (fee_refunded_micros <= fee_micros);

ALTER TABLE payments.refunds
  ADD COLUMN fee_micros bigint NOT NULL DEFAULT 0 CHECK (fee_micros >= 0),
  ADD CONSTRAINT refunds_fee_within_amount CHECK (fee_micros <= amount_micros);
