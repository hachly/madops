-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.checkouts
  ADD COLUMN upsell_price_ids uuid[] NOT NULL DEFAULT '{}' CHECK (cardinality(upsell_price_ids) <= 10),
  ADD COLUMN card_link_id uuid;
ALTER TABLE payments.checkouts
  ADD CONSTRAINT checkouts_card_link FOREIGN KEY (sub_account_id, account_id, card_link_id) REFERENCES payments.card_links (sub_account_id, account_id, id);

UPDATE engine.due_tools SET planned_by = array_append(planned_by, 'payments.upsells.accept')
 WHERE tool = 'payments.subscriptions.renew' AND NOT ('payments.upsells.accept' = ANY (planned_by));
