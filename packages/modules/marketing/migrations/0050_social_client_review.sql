-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE campaigns ADD COLUMN approved_request_id uuid,
  ADD FOREIGN KEY (sub_account_id, account_id, approved_request_id)
    REFERENCES campaign_approvals (sub_account_id, account_id, id);
ALTER TABLE campaign_review_links ADD COLUMN content_version integer CHECK (content_version > 0),
  ADD COLUMN approval_request_id uuid,
  ADD FOREIGN KEY (sub_account_id, account_id, approval_request_id)
    REFERENCES campaign_approvals (sub_account_id, account_id, id);
ALTER TABLE campaign_approvals ADD COLUMN client_review_email text,
  ADD COLUMN staff_review jsonb CHECK (staff_review IS NULL OR jsonb_typeof(staff_review) = 'object');
