-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE calendar_waitlist (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  calendar_id uuid NOT NULL,
  contact_id uuid NOT NULL,
  start_at timestamptz NOT NULL,
  end_at timestamptz NOT NULL CHECK (end_at > start_at),
  state text NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'booked', 'left')),
  link_id uuid NOT NULL,
  place_open boolean NOT NULL DEFAULT false,
  told_at timestamptz,
  booking_id uuid,
  joined_at timestamptz NOT NULL,
  PRIMARY KEY (sub_account_id, account_id, id),
  FOREIGN KEY (sub_account_id, account_id, calendar_id) REFERENCES calendar_objects (sub_account_id, account_id, id)
);
COMMENT ON TABLE calendar_waitlist IS 'Who waits for a place in a full class (a Calendar and a start). A class cancelled or begun has no list: nothing is written for that.';
COMMENT ON COLUMN calendar_waitlist.place_open IS 'The place open now is one they were told of; false again once the class is full.';
CREATE INDEX calendar_waitlist_waiting ON calendar_waitlist (sub_account_id, calendar_id, start_at, joined_at) WHERE state = 'waiting';
CREATE INDEX calendar_waitlist_by_contact ON calendar_waitlist (sub_account_id, contact_id);
ALTER TABLE calendar_waitlist ENABLE ROW LEVEL SECURITY;
ALTER TABLE calendar_waitlist FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON calendar_waitlist TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON calendar_waitlist TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE ON calendar_waitlist TO mados_app;

CREATE FUNCTION calendars_waiting_link_lasts(p_waiting uuid) RETURNS void
  LANGUAGE plpgsql VOLATILE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
BEGIN
  IF t.account_id IS NULL OR t.sub_account_id IS NULL THEN
    RETURN;
  END IF;
  UPDATE tenancy.public_tokens p SET expires_at = w.start_at + interval '7 days'
    FROM public.calendar_waitlist w
    JOIN public.calendar_objects o ON o.sub_account_id = w.sub_account_id AND o.account_id = w.account_id AND o.id = w.link_id AND o.kind = 'calendar-link'
   WHERE w.sub_account_id = t.sub_account_id AND w.account_id = t.account_id AND w.id = p_waiting AND o.slug IS NOT NULL
     AND p.sub_account_id = t.sub_account_id AND p.account_id = t.account_id AND p.kind = 'calendars.page'
     AND p.token_sha256 = tenancy.public_token_sha256(o.slug) AND p.expires_at > now();
END
$$;
REVOKE ALL ON FUNCTION calendars_waiting_link_lasts(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION calendars_waiting_link_lasts(uuid) TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.calendar_waitlist', 'moves', 'Who waits for a class goes with its Calendar.');

DO $$
BEGIN
  IF to_regclass('tenancy.merge_rules') IS NOT NULL THEN
    INSERT INTO tenancy.merge_rules (relation, col, rule, why) VALUES
      ('public.calendar_waitlist', 'contact_id', 'moves', 'The classes this person waits for.');
  END IF;
END
$$;
