-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DROP INDEX membership_entitlements_one_live;
CREATE UNIQUE INDEX membership_entitlements_one_live_item ON membership_entitlements (sub_account_id, account_id, contact_id, item_id) WHERE ended_at IS NULL AND item_id IS NOT NULL;
CREATE INDEX membership_entitlements_holder ON membership_entitlements (sub_account_id, contact_id);
DROP INDEX membership_entitlements_source_ref;
CREATE INDEX membership_entitlements_source_ref ON membership_entitlements (sub_account_id, source_ref) WHERE source_ref IS NOT NULL;
UPDATE membership_entitlements e SET surfaces = e.surfaces - 'subscriptionId'
  FROM membership_objects p
 WHERE e.source = 'purchase' AND e.surfaces ? 'subscriptionId' AND p.sub_account_id = e.sub_account_id AND p.account_id = e.account_id AND p.id = e.plan_id
   AND coalesce(jsonb_typeof(p.data -> 'recurring'), 'null') = 'null';
