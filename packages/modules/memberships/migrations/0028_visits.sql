-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE membership_visits (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  contact_id uuid NOT NULL,
  grant_id uuid NOT NULL,
  kind text NOT NULL CHECK (kind IN ('grant', 'used', 'back', 'adjusted', 'ended')),
  visits integer,
  entitlement_id uuid,
  plan_id uuid,
  paid_by text,
  valid_from timestamptz,
  valid_until timestamptz,
  calendar_ids uuid[],
  booking_id uuid,
  reason text,
  by_principal jsonb,
  op_key text NOT NULL,
  created_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id),
  UNIQUE (sub_account_id, account_id, op_key),
  FOREIGN KEY (sub_account_id, account_id, contact_id) REFERENCES records (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, entitlement_id) REFERENCES membership_entitlements (sub_account_id, account_id, id),
  CHECK ((kind = 'grant') = (id = grant_id)),
  CHECK (kind <> 'grant' OR (valid_from IS NOT NULL AND valid_until > valid_from AND calendar_ids IS NOT NULL AND (visits IS NULL OR visits > 0))),
  CHECK (kind = 'grant' OR (visits IS NOT NULL AND valid_from IS NULL AND valid_until IS NULL AND calendar_ids IS NULL AND entitlement_id IS NULL)),
  CHECK (kind <> 'used' OR (visits < 0 AND booking_id IS NOT NULL)),
  CHECK (kind <> 'back' OR (visits > 0 AND booking_id IS NOT NULL)),
  CHECK (kind <> 'ended' OR visits <= 0)
);
CREATE INDEX membership_visits_contact ON membership_visits (sub_account_id, contact_id, created_at);
CREATE INDEX membership_visits_grant ON membership_visits (sub_account_id, grant_id);
CREATE INDEX membership_visits_booking ON membership_visits (sub_account_id, booking_id) WHERE booking_id IS NOT NULL;
CREATE INDEX membership_visits_paid_by ON membership_visits (sub_account_id, paid_by) WHERE paid_by IS NOT NULL;

ALTER TABLE membership_visits ENABLE ROW LEVEL SECURITY;
ALTER TABLE membership_visits FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON membership_visits TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON membership_visits TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT ON membership_visits TO mados_app;

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('memberships.visits.expire', 'A pack''s last day over with visits left on it: said once, for the business''s workflows.',
   '{memberships.entitlements.grant,memberships.members.invite,memberships.visits.adjust,calendars.classes.cancel}', '{import}');

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.membership_visits', 'moves', 'The visits its Members bought and used go with the Sub-account.');

DO $$
BEGIN
  IF to_regclass('tenancy.merge_rules') IS NOT NULL THEN
    INSERT INTO tenancy.merge_rules (relation, col, rule, why) VALUES
      ('public.membership_visits', 'contact_id', 'moves', 'The visits this person has left and used.');
  END IF;
END
$$;

CREATE FUNCTION public.memberships_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.membership_visits v SET reason = NULL
     WHERE v.sub_account_id = NEW.sub_account_id AND v.account_id = NEW.account_id AND v.reason IS NOT NULL
       AND (v.contact_id = NEW.contact_id OR v.grant_id IN (
         SELECT g.id FROM public.membership_visits g
          WHERE g.sub_account_id = NEW.sub_account_id AND g.account_id = NEW.account_id AND g.contact_id = NEW.contact_id))
     RETURNING v.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_ids);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.memberships_forget_erased() FROM PUBLIC;

CREATE TRIGGER memberships_forget_erased AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.memberships_forget_erased();
