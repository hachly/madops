-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE bookings ADD COLUMN booked_as jsonb CHECK (booked_as IS NULL OR jsonb_typeof(booked_as) = 'object');

CREATE OR REPLACE FUNCTION public.calendars_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
BEGIN
  WITH blanked AS (
    UPDATE public.bookings b SET answers = '{}', guests = '[]', title = NULL, booked_as = NULL,
           reminders = coalesce((SELECT jsonb_agg(r.value || jsonb_build_object('text', '') ORDER BY r.n)
                                   FROM jsonb_array_elements(b.reminders) WITH ORDINALITY AS r(value, n)), '[]'::jsonb),
           erased_at = coalesce(b.erased_at, now())
     WHERE b.sub_account_id = NEW.sub_account_id AND b.account_id = NEW.account_id AND b.contact_id = NEW.contact_id
     RETURNING b.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  PERFORM public.contact_erasure_blank(NEW.sub_account_id, NEW.account_id, NEW.contact_id, v_ids);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.calendars_forget_erased() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.calendars_forget_erased() TO mados_app;
