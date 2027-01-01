-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX ads_lead_form_ref ON ads (lead_form_ref, external_ref) WHERE lead_form_ref IS NOT NULL;

CREATE INDEX ad_leads_network_ref ON ad_leads (sub_account_id, account_id, external_ref);
