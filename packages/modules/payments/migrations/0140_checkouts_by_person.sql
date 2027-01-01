-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX orders_by_contact ON payments.orders (sub_account_id, contact_id) WHERE contact_id IS NOT NULL;
CREATE INDEX checkouts_by_sent_to ON payments.checkouts (sub_account_id, (customer ->> 'sentTo')) WHERE customer ->> 'sentTo' IS NOT NULL;
CREATE INDEX checkouts_by_phone ON payments.checkouts (sub_account_id, phone) WHERE phone IS NOT NULL;
