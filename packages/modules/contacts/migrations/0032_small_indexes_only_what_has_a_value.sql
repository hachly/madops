-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX contacts_with_email ON contacts (sub_account_id, lower(email)) WHERE email IS NOT NULL;
CREATE INDEX contacts_with_phone ON contacts (sub_account_id, phone) WHERE phone IS NOT NULL;
CREATE INDEX contacts_with_email_status ON contacts (sub_account_id, email_status) WHERE email_status IS NOT NULL;
CREATE INDEX contacts_with_last_activity ON contacts (sub_account_id, last_activity_at) WHERE last_activity_at IS NOT NULL;
CREATE INDEX contacts_with_first_name ON contacts (sub_account_id, account_id, first_name_folded, id) WHERE first_name_folded IS NOT NULL;
DROP INDEX contacts_first_name_folded, contacts_by_email, contacts_by_phone, contacts_by_email_status, contacts_by_last_activity;
