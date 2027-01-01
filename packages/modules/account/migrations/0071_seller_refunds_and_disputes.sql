-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE UNIQUE INDEX plan_payments_one_seller_refund ON public.plan_payments
  (account_id, provider, payment_account_id, provider_refund_id) NULLS NOT DISTINCT
  WHERE kind = 'refunded' AND provider_refund_id IS NOT NULL;
CREATE UNIQUE INDEX plan_payments_one_seller_dispute_stage ON public.plan_payments
  (account_id, provider, payment_account_id, provider_payment_id, kind) NULLS NOT DISTINCT
  WHERE kind LIKE 'dispute-%' AND provider_payment_id IS NOT NULL;

DROP INDEX public.plan_payments_one_refund;
DROP INDEX public.plan_payments_one_dispute_stage;
