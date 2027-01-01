-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_accounts ADD COLUMN lead_webhook_secret_id uuid,
  ADD FOREIGN KEY (sub_account_id, account_id, lead_webhook_secret_id) REFERENCES secrets.secrets (sub_account_id, account_id, id),
  ADD COLUMN has_local_services boolean;
