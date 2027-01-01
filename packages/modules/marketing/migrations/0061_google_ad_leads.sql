-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_accounts ADD COLUMN forms_read_at timestamptz;
--> statement-breakpoint
ALTER TABLE ad_leads ADD COLUMN ad_id uuid,
  ADD FOREIGN KEY (sub_account_id, account_id, ad_id) REFERENCES ads (sub_account_id, account_id, id);
--> statement-breakpoint
UPDATE engine.due_tools SET planned_by = planned_by || '{ad-accounts.connect}' WHERE tool = 'ad-leads.check';
