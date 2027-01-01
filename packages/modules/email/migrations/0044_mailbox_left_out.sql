-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE email_mailbox_mail ADD COLUMN left_out text CHECK (length(left_out) <= 320);
CREATE INDEX email_mailbox_mail_left_out ON email_mailbox_mail (sub_account_id, account_id, mailbox_id, left_out) WHERE left_out IS NOT NULL;
