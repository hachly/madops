-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION memberships_entitlement_moved() RETURNS trigger
  LANGUAGE plpgsql
  AS $$
DECLARE
  may_differ constant text[] := ARRAY['ended_at', 'ended_reason', 'ends_at', 'starts_at', 'surfaces', 'version'];
BEGIN
  IF to_jsonb(NEW) - may_differ = to_jsonb(OLD) - may_differ
     AND (NEW.ended_at IS NULL OR NEW.ended_at IS NOT DISTINCT FROM OLD.ended_at)
     AND (NEW.ends_at IS NULL OR NEW.ends_at >= OLD.ends_at)
     AND (NEW.ends_at IS NOT DISTINCT FROM OLD.ends_at OR NOT OLD.surfaces ? 'paidUntil')
     AND NEW.starts_at <= OLD.starts_at
     AND NEW.surfaces IN (OLD.surfaces, OLD.surfaces - 'paused')
  THEN
    RETURN NULL;
  END IF;
  UPDATE public.membership_members SET permission_version = permission_version + 1
   WHERE sub_account_id = NEW.sub_account_id AND account_id = NEW.account_id AND contact_id IN (OLD.contact_id, NEW.contact_id);
  RETURN NULL;
END
$$;

CREATE OR REPLACE TRIGGER membership_entitlements_moved
  AFTER UPDATE OF ended_at, ends_at, starts_at, contact_id, offer_id, item_kind, item_id, source, plan_id ON membership_entitlements
  FOR EACH ROW EXECUTE FUNCTION memberships_entitlement_moved();
