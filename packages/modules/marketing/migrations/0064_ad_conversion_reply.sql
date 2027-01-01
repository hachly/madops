-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ad_conversions ADD COLUMN received integer, ADD COLUMN messages text[], ADD COLUMN trace text;

CREATE INDEX ad_leads_contact ON ad_leads (sub_account_id, account_id, contact_id) WHERE contact_id IS NOT NULL;
