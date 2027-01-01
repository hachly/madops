-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.conversations_text_days_trashed(p_account uuid, p_from date, p_days integer)
  RETURNS TABLE (day date, texts integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT (d.due_at AT TIME ZONE 'UTC')::date, count(*)::integer
      FROM public.sub_accounts s
      JOIN public.message_dispatches d ON d.sub_account_id = s.id AND d.account_id = s.account_id
     WHERE s.account_id = p_account AND NOT tenancy.sub_account_live(s.account_id, s.id)
       AND d.state = 'pending'
       AND (d.due_at AT TIME ZONE 'UTC')::date >= p_from AND (d.due_at AT TIME ZONE 'UTC')::date < p_from + p_days
       AND public.conversations_text_counted(d.sub_account_id, d.account_id, d.message_id, d.state)
     GROUP BY 1
  $$;
REVOKE ALL ON FUNCTION public.conversations_text_days_trashed(uuid, date, integer) FROM PUBLIC;

CREATE OR REPLACE FUNCTION public.conversations_text_volume(p_new_days integer, p_days integer)
  RETURNS TABLE (account_made timestamptz, first_day date, today date, counts integer[], per_day integer[])
  LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    t tenancy.tenant := tenancy.current();
    v_account uuid := t.account_id;
    v_made timestamptz;
    v_today date := (pg_catalog.now() AT TIME ZONE 'UTC')::date;
    v_days integer := LEAST(GREATEST(COALESCE(p_days, 1), 1), 31);
  BEGIN
    IF NOT (t.principal_kind IN ('system', 'provider', 'live-ai-agent')
            OR permissions.caller_may_tool('conversations.send') OR permissions.caller_may_tool('conversations.texting-volume.get')) THEN
      RETURN;
    END IF;
    SELECT a.created_at INTO v_made FROM public.accounts a WHERE a.id = v_account;
    IF v_made IS NULL OR v_made + pg_catalog.make_interval(days => LEAST(GREATEST(COALESCE(p_new_days, 0), 0), 90)) <= pg_catalog.now() THEN
      RETURN;
    END IF;
    RETURN QUERY
      WITH trashed AS (SELECT f.day, f.texts FROM public.conversations_text_days_trashed(v_account, v_today, v_days) f)
      SELECT v_made,
             (SELECT pg_catalog.min(x.day) FROM public.conversations_text_days x WHERE x.account_id = v_account AND x.texts > 0),
             v_today,
             ARRAY(SELECT GREATEST(COALESCE((SELECT x.texts FROM public.conversations_text_days x WHERE x.account_id = v_account AND x.day = v_today + g.i), 0)
                                   - COALESCE((SELECT f.texts FROM trashed f WHERE f.day = v_today + g.i), 0), 0)
                     FROM pg_catalog.generate_series(0, v_days - 1) AS g(i) ORDER BY g.i),
             (SELECT r.per_day FROM public.conversations_text_ramps r WHERE r.account_id = v_account);
  END
  $$;

CREATE OR REPLACE FUNCTION public.conversations_text_days_keep() RETURNS trigger
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
  DECLARE
    v_old boolean := false;
    v_new boolean := false;
    v_texts integer;
    v_day date;
  BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
      v_old := public.conversations_text_counted(OLD.sub_account_id, OLD.account_id, OLD.message_id, OLD.state);
    END IF;
    IF TG_OP IN ('INSERT', 'UPDATE') THEN
      v_new := public.conversations_text_counted(NEW.sub_account_id, NEW.account_id, NEW.message_id, NEW.state);
    END IF;
    IF TG_OP = 'UPDATE' AND v_old AND v_new AND OLD.account_id = NEW.account_id
       AND (OLD.due_at AT TIME ZONE 'UTC')::date = (NEW.due_at AT TIME ZONE 'UTC')::date THEN
      RETURN NULL;
    END IF;
    IF v_old THEN
      UPDATE public.conversations_text_days SET texts = GREATEST(texts - 1, 0)
       WHERE account_id = OLD.account_id AND day = (OLD.due_at AT TIME ZONE 'UTC')::date;
    END IF;
    IF v_new THEN
      v_day := (NEW.due_at AT TIME ZONE 'UTC')::date;
      INSERT INTO public.conversations_text_days (account_id, day, texts) VALUES (NEW.account_id, v_day, 1)
        ON CONFLICT (account_id, day) DO UPDATE SET texts = public.conversations_text_days.texts + 1
        RETURNING texts INTO v_texts;
      IF (TG_OP = 'INSERT' OR NOT v_old) AND NEW.text_cap IS NOT NULL AND v_texts > NEW.text_cap
         AND v_texts - COALESCE((SELECT f.texts FROM public.conversations_text_days_trashed(NEW.account_id, v_day, 1) f), 0) > NEW.text_cap THEN
        RAISE EXCEPTION 'the texts of % are already at its volume of %', v_day, NEW.text_cap
          USING ERRCODE = 'serialization_failure';
      END IF;
    END IF;
    RETURN NULL;
  END
  $$;
