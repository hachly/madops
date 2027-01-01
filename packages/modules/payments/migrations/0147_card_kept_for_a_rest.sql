-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.card_links
  ADD COLUMN agreed jsonb CHECK (agreed IS NULL OR (agreed ?& ARRAY['amountMicros', 'currency', 'reference'] AND (agreed->>'amountMicros')::bigint > 0)),
  ADD COLUMN used_by_payment uuid;
COMMENT ON COLUMN payments.card_links.agreed IS 'What its card may be charged for and nothing else: up to this sum, once, for what the reference names. Empty: whatever the Contact agrees to.';
COMMENT ON COLUMN payments.card_links.used_by_payment IS 'The payment that took what was agreed.';
GRANT INSERT (agreed), UPDATE (used_by_payment) ON payments.card_links TO mados_app;
