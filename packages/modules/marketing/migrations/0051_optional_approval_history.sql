-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE campaigns
  DROP CONSTRAINT campaigns_sub_account_id_account_id_approved_request_id_fkey,
  ADD CONSTRAINT campaigns_approved_request_fk
    FOREIGN KEY (sub_account_id, account_id, approved_request_id)
    REFERENCES campaign_approvals (sub_account_id, account_id, id)
    ON DELETE SET NULL (approved_request_id) DEFERRABLE INITIALLY IMMEDIATE;
